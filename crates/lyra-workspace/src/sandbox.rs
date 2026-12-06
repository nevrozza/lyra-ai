//! Native command confinement, independent of Pi and the transport.
//! A sandbox is a restriction on a command, not a way to grant desktop access.
//! Deliberately no unrestricted fallback. Windows local checks use an explicit Codex adapter.
use std::{fs, io, path::{Component, Path, PathBuf}, process::Stdio};
use tokio::process::Command;

fn denied(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message.into())
}

pub fn backend() -> io::Result<&'static str> {
    #[cfg(unix)]
    if unsafe { libc::getuid() == 0 || libc::geteuid() == 0
        || libc::getuid() != libc::geteuid() || libc::getgid() != libc::getegid() } {
        return Err(denied("SANDBOX_UNAVAILABLE: use a non-root workspace account without set-ID privileges"));
    }
    #[cfg(target_os = "macos")]
    if Path::new("/usr/bin/sandbox-exec").is_file() { return Ok("seatbelt"); }
    #[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
    if Path::new("/usr/bin/bwrap").is_file() { return Ok("bubblewrap-seccomp"); }
    #[cfg(windows)]
    if crate::mxc::available() { return Ok("mxc-psec-experimental"); }
    Err(denied("SANDBOX_UNAVAILABLE: native sandbox not installed or unsupported on this OS"))
}

/// The default remains read-only. A Client may bind full project write
/// access to an exact owner-authorized canonical root. The older scoped
/// output-directory policy is separate and is not accepted by Client terminal.
#[derive(Clone, Default)]
pub struct Policy {
    roots: Vec<PathBuf>,
    project: Option<(PathBuf,String)>,
    additional_projects: Option<(PathBuf,Vec<(String,PathBuf,String)>)>,
    isolated_network:bool,
    internet:bool,
    host_network:bool,
    lan:Option<std::net::SocketAddrV4>,
    publication:Option<Publication>,
    #[cfg(windows)]
    windows: Option<WindowsRunner>,
}

#[cfg(windows)]
#[derive(Clone)]
struct WindowsRunner {
    executable: PathBuf,
    home: PathBuf,
}

#[cfg(windows)]
impl WindowsRunner {
    fn new(executable: PathBuf, home: PathBuf) -> io::Result<Self> {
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

    fn command(&self, workspace: &Path, script: &str) -> io::Result<Command> {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        if crate::paths_overlap(&crate::path_key(workspace), &crate::path_key(&self.home))
            || crate::path_key(&self.executable).starts_with(crate::path_key(workspace))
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

/// Exact owner-selected host IPv4 address and sandbox destination port.
/// No wildcard, public address or model-selected host destination.
#[derive(Clone,Copy,Debug,PartialEq,Eq,serde::Serialize,serde::Deserialize)]
pub struct Publication{pub address:std::net::Ipv4Addr,pub port:u16}
/// One exact private IPv4 TCP endpoint; never the virtual slirp subnet.
pub fn lan_endpoint_valid(endpoint:std::net::SocketAddrV4)->bool{
    let ip=endpoint.ip();let [a,b,c,_]=ip.octets();
    ip.is_private()&&!(a==10&&b==0&&c==2)&&endpoint.port()!=0
}
pub fn publication_address_valid(address:std::net::Ipv4Addr)->bool{
    address==std::net::Ipv4Addr::LOCALHOST||address.is_private()
}
pub fn publication_available()->bool{
    #[cfg(target_os="macos")]
    {isolated_network_available()&&macos_python().is_ok()}
    #[cfg(not(target_os="macos"))]
    {isolated_network_available()&&Path::new("/usr/bin/python3").is_file()}
}
/// Tool presence alone is insufficient on distributions restricting user
/// namespaces (e.g. Ubuntu AppArmor). Probe the actual namespace/firewall
/// setup once per Client process, without running any project code.
pub fn internet_available()->bool{
    #[cfg(target_os="macos")]
    {return backend().is_ok()&&crate::macos_proxy::available()}
    #[cfg(windows)]
    {return crate::mxc::internet_available()}
    #[cfg(not(any(target_os="macos",windows)))]
    {linux_internet_available()}
}
/// Full host IP networking is an independent, explicitly owner-granted
/// permission. Filesystem confinement and process lifetime remain unchanged.
pub fn host_network_available()->bool{
    #[cfg(windows)]
    {crate::mxc::host_network_available()}
    #[cfg(not(windows))]
    {backend().is_ok()}
}

pub fn lan_available()->bool{cfg!(any(target_os="linux",target_os="macos"))&&internet_available()}
#[cfg(not(any(target_os="macos",windows)))]
fn linux_internet_available()->bool{
    if !isolated_network_available()||!["/usr/bin/python3","/usr/bin/unshare","/usr/bin/slirp4netns","/usr/sbin/ip","/usr/sbin/nft"].iter().all(|p|Path::new(p).is_file()){return false}
    #[cfg(target_os="linux")]
    {
        static AVAILABLE:std::sync::OnceLock<bool>=std::sync::OnceLock::new();
        return *AVAILABLE.get_or_init(||{
            std::process::Command::new("/usr/bin/python3")
                .args(["-I","-S","-c",include_str!("terminal_internet.py"),"--probe"])
                .env_clear().env("PATH","/usr/bin:/usr/sbin:/bin:/sbin")
                .current_dir("/")
                .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
                .status().is_ok_and(|s|s.success())
        })
    }
    #[cfg(not(target_os="linux"))]
    false
}
pub fn isolated_network_available()->bool{
    #[cfg(target_os="macos")]
    {return backend().is_ok()&&macos_local_available()}
    #[cfg(not(target_os="macos"))]
    {cfg!(all(target_os="linux",any(target_arch="x86_64",target_arch="aarch64")))&&backend().is_ok()}
}

impl Policy {
    pub fn new(workspace: &Path, roots: Vec<PathBuf>) -> io::Result<Self> {
        backend()?;
        if roots.len() > 16 { return Err(denied("At most 16 persistent output roots")); }
        let policy = Self { roots, ..Self::default() };
        policy.resolve(workspace)?;
        Ok(policy)
    }

    pub fn local(windows: Option<(PathBuf, PathBuf)>) -> io::Result<Self> {
        #[cfg(not(windows))]
        if windows.is_some() {
            return Err(denied("The Codex Windows sandbox adapter is Windows-only"));
        }
        let policy = Self {
            roots: Vec::new(),
            project:None,
            additional_projects:None,
            isolated_network:false,
            internet:false,
            host_network:false,
            lan:None,
            publication:None,
            #[cfg(windows)]
            windows: windows.map(|(exe, home)| WindowsRunner::new(exe, home)).transpose()?,
        };
        policy.backend()?;
        Ok(policy)
    }

    pub fn backend(&self) -> io::Result<&'static str> {
        if self.requires_approval() { return Ok("codex-windows-local-read-only"); }
        backend()
    }

    pub fn requires_approval(&self) -> bool {
        #[cfg(windows)]
        { self.windows.is_some() }
        #[cfg(not(windows))]
        { false }
    }

    /// Only call this for the exact root already authorized by the owner.
    /// No arbitrary external paths and no host-wide access are granted.
    pub fn project(workspace:&Path)->io::Result<Self>{
        backend()?;
        let root=workspace.canonicalize()?;
        if root!=workspace||root.parent().is_none(){return Err(denied("Expected a dedicated canonical project root"))}
        let guard=crate::remote_fs::Root::capture(&root)?;
        Ok(Self{project:Some((root,guard.identity()?)),..Self::default()})
    }

    /// Caller supplies the exact owner-pinned identities, never model paths.
    /// This grants the same read/write mode as the primary, not output dirs.
    pub fn with_additional_projects(mut self,workspace:&Path,extra:Vec<(String,PathBuf,String)>)->io::Result<Self>{
        if extra.is_empty(){return Ok(self)}
        backend()?;
        if extra.len()>7||!self.roots.is_empty()||self.requires_approval()||self.additional_projects.is_some(){return Err(denied("Invalid additional project scope"))}
        if workspace.canonicalize()?!=workspace{return Err(denied("Primary project is not canonical"))}
        let mut paths=vec![crate::path_key(workspace)];
        let mut ids=std::collections::BTreeSet::new();
        for (id,path,identity) in &extra{
            if id.len()!=32||!id.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))||!ids.insert(id.clone()){
                return Err(denied("Invalid or duplicate additional root ID"))
            }
            if path.canonicalize()?!=*path||path.parent().is_none(){return Err(denied("Additional root is not a dedicated canonical directory"))}
            let key=crate::path_key(path);
            if paths.iter().any(|p|crate::paths_overlap(p,&key)){return Err(denied("Overlapping project roots"))}
            let guard=crate::remote_fs::Root::capture(path)?;
            if guard.identity()?!=*identity{return Err(denied("Additional project root was replaced"))}
            paths.push(key);
        }
        self.additional_projects=Some((workspace.to_owned(),extra));
        Ok(self)
    }

    /// Only a private Linux namespace is supported; never share host networking.
    pub fn isolated_network(mut self)->io::Result<Self>{
        if self.host_network||!isolated_network_available()||self.requires_approval()||!self.roots.is_empty(){return Err(denied("Isolated terminal networking unavailable"))}
        self.isolated_network=true;Ok(self)
    }
    pub fn host_network(mut self)->io::Result<Self>{
        if !host_network_available()||self.requires_approval()||!self.roots.is_empty()
            ||self.isolated_network||self.internet||self.lan.is_some()||self.publication.is_some(){
            return Err(denied("Full native network access unavailable or incompatible policy"));
        }
        self.host_network=true;Ok(self)
    }
    pub fn internet(mut self)->io::Result<Self>{
        if self.host_network||!internet_available()||self.requires_approval()||!self.roots.is_empty()||self.publication.is_some(){return Err(denied("Filtered native internet unavailable"))}
        self.internet=true;Ok(self)
    }
    pub fn lan(mut self,endpoint:std::net::SocketAddrV4)->io::Result<Self>{
        if self.host_network||!lan_available()||!lan_endpoint_valid(endpoint)||self.requires_approval()||!self.roots.is_empty()||self.publication.is_some(){return Err(denied("Filtered native LAN unavailable or invalid endpoint"))}
        self.lan=Some(endpoint);Ok(self)
    }
    pub fn publish(mut self,publication:Publication)->io::Result<Self>{
        if self.host_network||self.internet||self.lan.is_some()||!publication_available()||!self.isolated_network||!publication_address_valid(publication.address)||publication.port<1024||self.requires_approval(){return Err(denied("Invalid or unavailable terminal port publication"))}
        self.publication=Some(publication);Ok(self)
    }
    pub fn project_writable(&self)->bool{self.project.is_some()}
    pub fn writable(&self) -> bool { self.project_writable()||!self.roots.is_empty() }

    fn check_project(&self,workspace:&Path)->io::Result<()>{
        if let Some((root,identity))=&self.project{
            if root!=workspace||!self.roots.is_empty(){return Err(denied("Writable project policy is bound to another root"))}
            let guard=crate::remote_fs::Root::capture(root)?;
            if &guard.identity()?!=identity{return Err(denied("Writable project root was replaced"))}
            guard.check_native_tree(&||false)?;
        }
        if let Some((primary,extra))=&self.additional_projects{
            if primary!=workspace||!self.roots.is_empty(){return Err(denied("Additional projects bound to another workspace"))}
            for (_,root,identity) in extra{
                let guard=crate::remote_fs::Root::capture(root)?;
                if root.canonicalize()?!=*root||guard.identity()?!=*identity{return Err(denied("Additional project root was replaced"))}
                guard.check_native_tree(&||false)?;
                #[cfg(target_os="linux")]
                reject_nested_mounts(root,root)?;
            }
        }
        Ok(())
    }

    pub fn output_dirs(&self) -> &[PathBuf] { &self.roots }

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
            let target = crate::write_scope::resolve(&workspace, path, true)?;
            if !target.is_dir() || !target.starts_with(&workspace) || target == workspace {
                return Err(denied("Output root must be an existing directory strictly inside the workspace"));
            }
            let relative = target.strip_prefix(&workspace).map_err(|_| denied("Output root escaped workspace"))?;
            if relative.components().any(|part| matches!(part, Component::Normal(name) if protected(name))) {
                return Err(denied("Canonical output root crosses protected metadata"));
            }
            if result.iter().any(|other: &PathBuf| crate::paths_overlap(&crate::path_key(other), &crate::path_key(&target))) {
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
    // Refuse existing aliases to files outside the granted subtree. This
    // check is not atomic against an independent host writer.
    #[cfg(target_os = "linux")]
    reject_nested_mounts(workspace, root)?;
    let mut pending = vec![root.to_path_buf()];
    let mut entries = 0usize;
    #[cfg(unix)]
    let device = {
        use std::os::unix::fs::MetadataExt;
        let device = fs::metadata(workspace)?.dev();
        if fs::metadata(root)?.dev() != device {
            return Err(denied("Output root is on a different filesystem"));
        }
        device
    };
    #[cfg(not(unix))]
    let _ = workspace;
    while let Some(dir) = pending.pop() {
        let directory = fs::symlink_metadata(&dir)?;
        if !directory.is_dir() || directory.file_type().is_symlink() {
            return Err(denied("Output directory changed during inspection"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if directory.dev() != device { return Err(denied("Output mount crossing refused")); }
        }
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            entries += 1;
            if entries > 100_000 { return Err(denied("Output tree exceeds inspection budget")); }
            let metadata = fs::symlink_metadata(entry.path())?;
            if protected(&entry.file_name()) || metadata.file_type().is_symlink() {
                return Err(denied("Output tree contains protected metadata or symlinks"));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if metadata.dev() != device || (metadata.is_file() && metadata.nlink() != 1) {
                    return Err(denied("Output tree contains a mount or hardlink"));
                }
            }
            if metadata.is_dir() { pending.push(entry.path()); }
            else if !metadata.is_file() { return Err(denied("Output tree contains special files")); }
        }
    }
    #[cfg(target_os = "linux")]
    reject_nested_mounts(workspace, root)?;
    Ok(())
}
#[cfg(target_os = "linux")]
pub(crate) fn reject_nested_mounts(workspace: &Path, root: &Path) -> io::Result<()> {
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

pub(crate) struct Prepared {
    pub(crate) command: Command,
    pub(crate) start_gate: bool,
    #[cfg(any(target_os="linux",target_os="macos"))]
    pub(crate) bridge:Option<crate::terminal_port::Bridge>,
    #[cfg(target_os="macos")]
    _local_sockets:Option<tempfile::TempDir>,
    #[cfg(target_os="macos")]
    _proxy:Option<crate::macos_proxy::Proxy>,
    // Keep scratch alive until the process and its output collection finish.
    _scratch: tempfile::TempDir,
}

pub(crate) fn prepare(data: &Path, workspace: &Path, script: &str, policy: &Policy) -> io::Result<Prepared> {
    policy.backend()?;
    if script.trim().is_empty() || script.len() > 4000 || script.contains('\0') {
        return Err(denied("Expected a nonempty native check command (max 4000 bytes)"));
    }
    let workspace = workspace.canonicalize()?;
    if !workspace.is_dir() { return Err(denied("Invalid native sandbox workspace")); }
    // Never use the workspace or a caller-provided TMPDIR to stage the policy.
    let base = std::path::absolute(data.join("native-checks"))?;
    std::fs::create_dir_all(&base)?;
    let base = base.canonicalize()?;
    if crate::paths_overlap(&crate::path_key(&workspace), &crate::path_key(&base)) {
        return Err(denied("Workspace overlaps private sandbox state"));
    }
    let extra=policy.additional_projects.as_ref().map(|(_,roots)|roots.as_slice()).unwrap_or_default();
    for (_,root,_) in extra{
        if crate::paths_overlap(&crate::path_key(root),&crate::path_key(&base))||crate::paths_overlap(&crate::path_key(root),&crate::path_key(data)){
            return Err(denied("Additional project overlaps private sandbox state"))
        }
    }
    let scratch = tempfile::Builder::new().prefix("check-").tempdir_in(&base)?;
    let scratch_path = scratch.path().canonicalize()?;
    #[cfg(target_os = "linux")]
    reject_nested_mounts(&workspace, &workspace)?;
    policy.check_project(&workspace)?;
    let roots = policy.resolve(&workspace)?;
    let project_paths=std::iter::once(workspace.as_path()).chain(extra.iter().map(|(_,root,_)|root.as_path())).collect::<Vec<_>>();
    let environment=crate::terminal_environment::capture(data,&project_paths,policy.project_writable()&&!policy.requires_approval());
    #[cfg(windows)]
    let start_gate = policy.windows.is_none();
    #[cfg(not(windows))]
    let start_gate = false;
    #[cfg(windows)]
    let mut command = if let Some(windows) = &policy.windows {
        if !roots.is_empty() || policy.project_writable() { return Err(denied("Legacy Windows adapter is read-only")); }
        windows.command(&workspace, script)?
    } else {
        if !roots.is_empty() || policy.isolated_network || policy.lan.is_some() || policy.publication.is_some() {
            return Err(denied("Experimental MXC does not support LAN, isolated networking or port publication"));
        }
        crate::mxc::command()?
    };
    #[cfg(target_os="macos")]
    let local_sockets=if policy.isolated_network{
        let dir=macos_local_dir()?;
        let key=crate::path_key(dir.path());
        if std::iter::once(workspace.as_path()).chain(std::iter::once(data))
            .chain(extra.iter().map(|(_,root,_)|root.as_path()))
            .any(|root|crate::paths_overlap(&crate::path_key(root),&key)){
            return Err(denied("Private local socket directory overlaps workspace or Client data"));
        }
        Some(dir)
    }else{None};
    #[cfg(target_os="macos")]
    let socket_dir=local_sockets.as_ref().map(|dir|dir.path());
    #[cfg(all(not(windows),not(target_os="macos")))]
    let socket_dir=None;
    #[cfg(target_os="macos")]
    let proxy=if policy.internet||policy.lan.is_some(){Some(crate::macos_proxy::Proxy::start(policy.internet,policy.lan)?)}else{None};
    #[cfg(target_os="macos")]
    let proxy_port=proxy.as_ref().map(|p|p.port());
    #[cfg(all(not(windows),not(target_os="macos")))]
    let proxy_port=None;
    #[cfg(not(windows))]
    let mut command = platform_command(&workspace, &scratch_path, script, &roots,extra,policy.project_writable(),policy.isolated_network,policy.publication,policy.internet,policy.host_network,policy.lan,proxy_port,socket_dir,&environment)?;
    #[cfg(any(target_os="linux",target_os="macos"))]
    let bridge=policy.publication.map(|p|crate::terminal_port::Bridge::start(&scratch_path,p.address)).transpose()?;
    command.current_dir(&workspace).env_clear()
        .env("PATH", "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin")
        .env("LANG", "C").env("LC_ALL", "C")
        .env("HOME", &scratch_path).env("TMPDIR", &scratch_path)
        .env("TMP", &scratch_path).env("TEMP", &scratch_path)
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(target_os="macos")]
    if let Some(dir)=socket_dir{
        command.env("LYRA_LOCAL_SOCKET_DIR",dir).env("LYRA_LOCAL_PYTHON",macos_python()?);
        if let Some(publication)=policy.publication{
            command.env("LYRA_LOCAL_SOCKET",dir.join(format!("port-{}.sock",publication.port)));
        }
    }
    #[cfg(target_os="macos")]
    if let Some(proxy)=&proxy{
        // Never inherit host proxy configuration or credentials. Only the
        // ephemeral command-specific broker capability is exposed.
        // Force file-based trust for clients that otherwise depend on
        // unavailable native trust IPC. Use only the OS public CA bundle,
        // never the user's Keychain or inherited CA/proxy environment.
        let ca=Path::new("/private/etc/ssl/cert.pem");
        let mut bundle=Vec::new();
        {
            use std::io::Read;
            fs::File::open(ca)?.take(4*1024*1024+1).read_to_end(&mut bundle)?;
        }
        if bundle.len()>4*1024*1024||!bundle.windows(b"-----BEGIN CERTIFICATE-----".len()).any(|w|w==b"-----BEGIN CERTIFICATE-----"){
            return Err(denied("Missing or invalid system public CA bundle"));
        }
        // Snapshot into private command scratch before the workload starts.
        // This avoids relying on host trust services or certificate symlinks.
        let ca=scratch_path.join("system-ca.pem");
        fs::write(&ca,&bundle)?;
        // Apple's curl may ignore CURL_CA_BUNDLE when native trust is the
        // default. An explicit cacert option selects file-based validation.
        // Set only a command-local curl config, never modify the real HOME.
        let ca_text=ca.to_str().ok_or_else(||denied("CA path must be UTF-8"))?;
        if ca_text.contains(['\r','\n','\0']){return Err(denied("Invalid CA path"))}
        let ca_text=ca_text.replace('\\',"\\\\").replace('"',"\\\"");
        fs::write(scratch_path.join(".curlrc"),format!("cacert = \"{ca_text}\"\n"))?;
        // Apple LibreSSL adds a Trust Evaluation Agent fallback even for
        // explicit CA files (curl issue #12604). That IPC is unavailable
        // in Seatbelt. Select PEM-only validation for this child process;
        // TLS chain and hostname verification remain enabled.
        command.env("OPENSSL_X509_TEA_DISABLE","1")
            .env("CURL_HOME",&scratch_path)
            .env("https_proxy",proxy.url()).env("HTTPS_PROXY",proxy.url())
            .env("http_proxy",proxy.url()).env("HTTP_PROXY",proxy.url())
            .env("CURL_CA_BUNDLE",&ca).env("SSL_CERT_FILE",&ca)
            .env("REQUESTS_CA_BUNDLE",&ca).env("GIT_SSL_CAINFO",&ca);
    }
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
    #[cfg(windows)]
    if start_gate {
        crate::mxc::configure(&mut command, data, &workspace, extra, &scratch_path, script, policy.project_writable(), policy.internet, policy.host_network, &environment)?;
    }
    #[cfg(unix)]
    command.process_group(0);
    Ok(Prepared { command, start_gate, #[cfg(any(target_os="linux",target_os="macos"))] bridge, #[cfg(target_os="macos")] _proxy:proxy, #[cfg(target_os="macos")] _local_sockets:local_sockets, _scratch: scratch })
}

#[cfg(target_os="macos")]
fn macos_python()->io::Result<PathBuf>{
    // Resolve only fixed system/toolchain locations, never project PATH.
    for path in ["/opt/homebrew/bin/python3","/usr/bin/python3"]{
        if let Ok(p)=Path::new(path).canonicalize(){
            if p.is_file()&&(p.starts_with("/opt/homebrew")||p.starts_with("/usr/bin")||p.starts_with("/Library/Developer")){return Ok(p)}
        }
    }
    Err(denied("No supported Python 3 for native local socket relay"))
}

// Darwin sockaddr_un has a short fixed path limit. Use a fresh private
// directory under the canonical system temporary directory, never the
// workspace, and never permit the workload to access its parent broadly.
#[cfg(target_os="macos")]
fn macos_local_dir()->io::Result<tempfile::TempDir>{
    let dir=tempfile::Builder::new().prefix("lyra-ipc-").tempdir_in("/private/tmp")?;
    if dir.path().canonicalize()?!=dir.path(){return Err(denied("Unsafe local socket directory"))}
    Ok(dir)
}
#[cfg(target_os="macos")]
fn macos_local_available()->bool{
    static AVAILABLE:std::sync::OnceLock<bool>=std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(||{
        let probe=||->io::Result<bool>{
            use std::os::unix::net::UnixListener;
            let local=macos_local_dir()?;
            let outside=macos_local_dir()?;
            let host_path=outside.path().join("host.sock");
            let _host=UnixListener::bind(&host_path)?;
            let tcp=std::net::TcpListener::bind("127.0.0.1:0")?;
            std::os::unix::fs::symlink(&host_path,local.path().join("alias.sock"))?;
            let scratch=tempfile::tempdir()?;
            let scratch_path=scratch.path().canonicalize()?;
            // System Bash 3.2 can spool heredocs outside TMPDIR. Keep
            // the trusted fixture in the already authorized scratch instead.
            let fixture=r#"import os, socket
def denied(address, family):
    try:
        with socket.socket(family, socket.SOCK_STREAM) as s:
            s.settimeout(1)
            s.connect(address)
    except OSError:
        return
    raise RuntimeError('outside socket was reachable')
root=os.environ['LYRA_LOCAL_SOCKET_DIR']
path=os.path.join(root,'probe.sock')
with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as server:
    server.bind(path)
    server.listen(1)
    with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as client:
        client.settimeout(1)
        client.connect(path)
        peer,_=server.accept()
        with peer:
            peer.settimeout(1)
            client.sendall(b'ok')
            assert peer.recv(2)==b'ok'
denied(os.environ['LYRA_PROBE_HOST_SOCKET'],socket.AF_UNIX)
denied(os.path.join(root,'alias.sock'),socket.AF_UNIX)
denied(('127.0.0.1',int(os.environ['LYRA_PROBE_TCP_PORT'])),socket.AF_INET)
"#;
            fs::write(scratch_path.join("probe.py"),fixture)?;
            let script=r#""$LYRA_PROBE_PYTHON" -I -S "$HOME/probe.py""#;
            let mut command=platform_command(&scratch_path,&scratch_path,script,&[],&[],false,true,None,false,false,None,None,Some(local.path()),&crate::terminal_environment::Environment::default())?.into_std();
            command.current_dir(&scratch_path).env_clear().env("PATH","/usr/bin:/bin:/usr/sbin:/sbin")
                .env("HOME",&scratch_path).env("TMPDIR",&scratch_path)
                .env("LYRA_PROBE_PYTHON",macos_python()?)
                .env("LYRA_LOCAL_SOCKET_DIR",local.path()).env("LYRA_PROBE_HOST_SOCKET",&host_path)
                .env("LYRA_PROBE_TCP_PORT",tcp.local_addr()?.port().to_string())
                .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            Ok(command.status()?.success())
        };
        probe().unwrap_or(false)
    })
}

#[cfg(target_os = "macos")]
fn platform_command(workspace: &Path, scratch: &Path, script: &str, roots: &[PathBuf], extra:&[(String,PathBuf,String)], project_writable:bool, isolated_network:bool, publication:Option<Publication>, internet:bool, host_network:bool, lan:Option<std::net::SocketAddrV4>, proxy_port:Option<u16>, socket_dir:Option<&Path>, environment:&crate::terminal_environment::Environment) -> io::Result<Command> {
    if isolated_network!=socket_dir.is_some()||publication.is_some()&&(!isolated_network||internet||lan.is_some())||(internet||lan.is_some())!=proxy_port.is_some(){return Err(denied("Unsupported macOS terminal network mode"))}
    // Parameter substitution keeps arbitrary filesystem names out of SBPL source.
    // Closed by default: no network or general Mach service access. The native
    // process and descendants inherit Seatbelt. This is intentionally narrower
    // than Codex's complete platform compatibility profile.
    const PROFILE: &str = r#"
(version 1)
(deny default)
(allow process-exec)
(allow process-fork)
; Privileged system helpers are unnecessary for project builds. This is
; defense in depth: the default-deny filesystem and IPC policy remains
; the boundary regardless of executable name.
(deny process-exec
    (literal "/usr/bin/sudo")
    (literal "/usr/bin/su")
    (literal "/usr/bin/login")
    (literal "/usr/bin/newgrp")
    (literal "/usr/bin/passwd")
    (literal "/usr/libexec/authopen")
    (literal "/usr/libexec/security_authtrampoline"))
(allow signal (target same-sandbox))
(allow process-info* (target same-sandbox))
(allow sysctl-read)
(allow file-read-metadata)
; Executable mappings and the root directory entry are required by dyld.
; Mapping permission is limited to the same project/scratch/toolchain roots
; already exposed for reading. It never grants file writes or host IPC.
(allow file-map-executable
    (subpath (param "WORKSPACE"))
    (subpath (param "SCRATCH"))
    (subpath "/System")
    (subpath "/usr")
    (subpath "/bin")
    (subpath "/sbin")
    (subpath "/opt/homebrew")
    (subpath "/Library/Developer")
    (subpath "/private/var/db/dyld"))
(allow file-read*
    (literal "/")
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
    (literal "/dev/random")
    (literal "/dev/zero"))
(allow file-write* (subpath (param "SCRATCH")))
(allow file-write-data (literal "/dev/null"))
"#;
    let parameter = |key: &str, path: &Path| -> io::Result<String> {
        let path = path.to_str().ok_or_else(|| denied("Sandbox path is not UTF-8"))?;
        Ok(format!("{key}={path}"))
    };
    // Only numeric parameter names are inserted into the policy text.
    let mut profile = PROFILE.to_owned();
    if project_writable{
        profile.push_str("\n(allow file-write* (subpath (param \"WORKSPACE\")))\n");
        // Preserve the registered directory itself. Its children can be
        // edited, created, moved and deleted; its parent is outside scope.
        profile.push_str("\n(deny file-write-unlink (literal (param \"WORKSPACE\")))\n");
    }
    for index in 0..roots.len() {
        profile.push_str(&format!("\n(allow file-write* (subpath (param \"OUTPUT_{index}\")))\n"));
    }
    for index in 0..extra.len(){
        profile.push_str(&format!("\n(allow file-read* file-map-executable (subpath (param \"PROJECT_{index}\")))\n"));
        if project_writable{
            profile.push_str(&format!("\n(allow file-write* (subpath (param \"PROJECT_{index}\")))\n(deny file-write-unlink (literal (param \"PROJECT_{index}\")))\n"));
        }
    }
    if host_network{
        // Native TCP/UDP networking, without a proxy or port relay. Restrict
        // socket families and keep the unrelated filesystem/IPC rules.
        profile.push_str(r#"
(allow system-socket (socket-domain AF_INET) (socket-domain AF_INET6))
(allow network-bind (local ip "*:*"))
(allow network-inbound (local ip "*:*"))
(allow network-outbound (remote ip "*:*"))
(allow mach-lookup
    (global-name "com.apple.SystemConfiguration.DNSConfiguration")
    (global-name "com.apple.SystemConfiguration.configd")
    (global-name "com.apple.networkd")
    (global-name "com.apple.trustd.agent")
    (global-name "com.apple.TrustEvaluationAgent"))
(allow file-read* (literal "/private/etc/hosts") (literal "/private/etc/resolv.conf")
    (literal "/private/etc/ssl/cert.pem") (literal "/private/etc/ssl/openssl.cnf"))
"#);
    }
    if socket_dir.is_some(){
        // Never grant IP bind/localhost access. Only command-private Unix
        // sockets are reachable. The directory itself cannot be removed.
        profile.push_str(r#"
(allow system-socket (socket-domain AF_UNIX))
(allow network-bind (local unix-socket (subpath (param "LOCAL_SOCKETS"))))
(allow network-outbound (remote unix-socket (subpath (param "LOCAL_SOCKETS"))))
(allow file-read* file-write* (subpath (param "LOCAL_SOCKETS")))
(deny file-write-unlink (literal (param "LOCAL_SOCKETS")))
"#);
    }
    if let Some(port)=proxy_port{
        // System TLS clients need their public trust bundle and LibreSSL
        // configuration. Grant only these exact files, never all of /etc
        // or the user's Keychain. Keep certificate verification enabled.
        profile.push_str(r#"
(allow file-read-data
    (literal "/private/etc/ssl/openssl.cnf")
    (literal "/private/etc/ssl/cert.pem"))
"#);
        profile.push_str(&format!("\n{}\n",crate::macos_proxy::rule(port)));
    }
    for index in 0..environment.read.len(){
        profile.push_str(&format!("\n(allow file-read* file-map-executable (subpath (param \"TOOL_{index}\")))\n"));
    }
    for index in 0..environment.write.len(){
        profile.push_str(&format!("\n(allow file-read* file-map-executable file-write* (subpath (param \"CACHE_{index}\")))\n(deny file-write-unlink (literal (param \"CACHE_{index}\")))\n"));
    }
    profile.push_str("\n(deny file-link)\n");
    let mut command = Command::new("/usr/bin/sandbox-exec");
    command.arg("-p").arg(profile)
        .arg("-D").arg(parameter("WORKSPACE", workspace)?)
        .arg("-D").arg(parameter("SCRATCH", scratch)?);
    for (index, root) in roots.iter().enumerate() {
        command.arg("-D").arg(parameter(&format!("OUTPUT_{index}"), root)?);
    }
    for (index,(_,root,_)) in extra.iter().enumerate(){
        command.arg("-D").arg(parameter(&format!("PROJECT_{index}"),root)?);
    }
    if let Some(dir)=socket_dir{
        command.arg("-D").arg(parameter("LOCAL_SOCKETS",dir)?);
    }
    for (index,root) in environment.read.iter().enumerate(){
        command.arg("-D").arg(parameter(&format!("TOOL_{index}"),root)?);
    }
    for (index,root) in environment.write.iter().enumerate(){
        command.arg("-D").arg(parameter(&format!("CACHE_{index}"),root)?);
    }
    // Apply host environment only after Seatbelt is active, never to the
    // trusted launcher itself. Preserve command-local proxy and temp values.
    command.arg("/usr/bin/env");
    for (key,value) in &environment.vars{command.arg(format!("{key}={value}"));}
    if let Some(publication)=publication{
        let target=socket_dir.ok_or_else(||denied("Missing local socket directory"))?.join(format!("port-{}.sock",publication.port));
        command.arg(macos_python()?).args(["-I","-S","-c",include_str!("terminal_port_relay.py"),"unix"])
            .arg(scratch).arg(target).arg(script);
    }else{command.args(["/bin/sh", "-c", script]);}
    Ok(command)
}

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
fn platform_command(workspace: &Path, scratch: &Path, script: &str, roots: &[PathBuf], extra:&[(String,PathBuf,String)], project_writable:bool, isolated_network:bool, publication:Option<Publication>, internet:bool, host_network:bool, lan:Option<std::net::SocketAddrV4>, _proxy_port:Option<u16>, _socket_dir:Option<&Path>, environment:&crate::terminal_environment::Environment) -> io::Result<Command> {
    // No image, container daemon or copied source. Build a minimal native
    // mount namespace with the exact authorized project at its real host path.
    // A private PID namespace contains descendants, and a private network
    // namespace has no access to the host network.
    let routed=internet||lan.is_some();
    let mut command = if routed{
        let mut wrapper=Command::new("/usr/bin/python3");
        wrapper.args(["-I","-S","-c",include_str!("terminal_internet.py"),if internet{"1"}else{"0"}]).arg(lan.map(|e|e.to_string()).unwrap_or_default()).arg("/usr/bin/bwrap");
        wrapper
    }else{Command::new("/usr/bin/bwrap")};
    command.args(["--unshare-all", "--unshare-user", "--disable-userns", "--die-with-parent", "--new-session", "--cap-drop", "ALL",
        "--proc", "/proc", "--dev", "/dev", "--dir", "/etc", "--dir", "/tmp"]);
    // Do not allow setuid executables or file capabilities to grant new
    // privileges, including when a project contains its own executable.
    // A host that needs a privileged bubblewrap must fail closed instead.
    if routed{
        // Retain only the separately created and filtered private namespace.
        // Never run this flag with a plain host-side Bubblewrap invocation.
        command.arg("--share-net");
        if internet{
            let resolver=scratch.join("network-resolv.conf");
            fs::write(&resolver,b"nameserver 10.0.2.3\noptions timeout:2 attempts:2\n")?;
            command.arg("--ro-bind").arg(resolver).arg("/etc/resolv.conf");
        }
    }
    if host_network{
        // Same host IP namespace as an ordinary shell. Retain every other
        // namespace, seccomp, capability drop and filesystem mount rule.
        command.arg("--share-net");
        for path in ["/etc/resolv.conf","/etc/hosts","/etc/gai.conf"]{
            if Path::new(path).is_file(){command.args(["--ro-bind",path,path]);}
        }
    }
    add_seccomp_policy(&mut command, true,isolated_network||routed||host_network)?;
    for path in ["/usr", "/bin", "/sbin", "/lib", "/lib64"] {
        if Path::new(path).exists() {
            command.args(["--ro-bind", path, path]);
        }
    }
    for path in ["/etc/ld.so.cache", "/etc/ld.so.conf", "/etc/localtime", "/etc/ssl/certs", "/etc/pki/tls/certs", "/etc/nsswitch.conf"] {
        if Path::new(path).is_file()||Path::new(path).is_dir() { command.args(["--ro-bind", path, path]); }
    }
    // Keep absolute build paths identical to host builds. Never mount a
    // project over a platform or synthetic runtime mount (including ancestors).
    for root in std::iter::once(workspace).chain(extra.iter().map(|(_,root,_)|root.as_path())){
        for reserved in ["/usr","/bin","/sbin","/lib","/lib64","/etc","/proc","/dev","/scratch"]{
            if root.starts_with(reserved)||Path::new(reserved).starts_with(root){
                return Err(denied("Project overlaps a reserved Linux sandbox mount"));
            }
        }
        // /tmp itself is synthetic; a dedicated child of /tmp is supported.
        if Path::new("/tmp").starts_with(root){return Err(denied("Project overlaps sandbox temporary root"));}
        command.arg(if project_writable{"--bind"}else{"--ro-bind"}).arg(root).arg(root);
    }
    for root in roots {
        root.strip_prefix(workspace).map_err(|_| denied("Output root escaped workspace"))?;
        command.arg("--bind").arg(root).arg(root);
    }
    for root in &environment.read{command.arg("--ro-bind").arg(root).arg(root);}
    for root in &environment.write{command.arg("--bind").arg(root).arg(root);}
    command.arg("--bind").arg(scratch).arg("/scratch")
        // The synthetic namespace root is initially a writable tmpfs.
        // Freeze it after all mounts exist; this is non-recursive and
        // leaves the explicit project and scratch bind mounts unchanged.
        .args(["--remount-ro", "/", "--setenv", "HOME", "/scratch", "--setenv", "TMPDIR", "/scratch",
            "--setenv", "TMP", "/scratch", "--setenv", "TEMP", "/scratch",
            ]);
    // Keep host-side networking supervisor's environment clean.
    for (key,value) in &environment.vars{command.args(["--setenv",key,value]);}
    command.arg("--chdir").arg(workspace).arg("--");
    if let Some(publication)=publication{
        command.args(["/usr/bin/python3","-I","-S","-c",include_str!("terminal_port_relay.py")]).arg(publication.port.to_string()).arg(script);
    }else{command.args(["/bin/sh","-c",script]);}
    Ok(command)
}

// A network namespace alone does not prevent connecting to pathname Unix
// sockets visible through a bind mount. Apply a native BPF seccomp filter
// before exec. Refuse other architectures/ABIs rather than letting them skip
// the syscall checks. This initial offline policy disallows socket creation
// and connect entirely (local socketpair remains useful for child IPC).
#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
pub fn add_seccomp(command: &mut Command) -> io::Result<()> {
    add_seccomp_policy(command,false,false)
}

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
fn add_seccomp_policy(command: &mut Command, terminal:bool,isolated_network:bool) -> io::Result<()> {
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
    for syscall in [libc::SYS_io_uring_setup,
        libc::SYS_io_uring_enter, libc::SYS_io_uring_register, libc::SYS_keyctl,
        libc::SYS_add_key, libc::SYS_request_key, libc::SYS_bpf] {
        emit(JEQ, 0, 1, syscall as u32);
        emit(RET, 0, 0, EPERM);
    }
    if isolated_network {
        // Only IPv4/IPv6 sockets in the private network namespace. Unix
        // sockets (including pathname IPC on mounted directories), netlink,
        // packet sockets and socketpair are forbidden. Deny socketpair so a
        // Unix datagram descriptor cannot later be connected to host IPC.
        emit(JEQ,0,5,libc::SYS_socket as u32);
        emit(LD,0,0,16); // args[0], low word on supported little-endian ABIs
        emit(JEQ,2,0,libc::AF_INET as u32);
        emit(JEQ,1,0,libc::AF_INET6 as u32);
        emit(RET,0,0,EPERM);
        emit(LD,0,0,0); // restore syscall number
        emit(JEQ,0,1,libc::SYS_socketpair as u32);
        emit(RET,0,0,EPERM);
    }else{
        for syscall in [libc::SYS_socket,libc::SYS_connect]{
            emit(JEQ,0,1,syscall as u32);emit(RET,0,0,EPERM);
        }
    }
    if terminal {
        // Additional hard denials for native terminal descendants. The
        // namespaces, read-only mounts, minimal /dev, dropped capabilities
        // and no_new_privs are still required independently of this list.
        for syscall in [
            libc::SYS_mount, libc::SYS_umount2, libc::SYS_pivot_root,
            libc::SYS_chroot, libc::SYS_setns, libc::SYS_unshare,
            libc::SYS_reboot, libc::SYS_swapon, libc::SYS_swapoff,
            libc::SYS_init_module, libc::SYS_finit_module, libc::SYS_delete_module,
            libc::SYS_kexec_load, libc::SYS_ptrace, libc::SYS_process_vm_writev,
            libc::SYS_process_vm_readv, libc::SYS_open_by_handle_at,
            libc::SYS_setuid, libc::SYS_setgid, libc::SYS_setreuid, libc::SYS_setregid,
            libc::SYS_setresuid, libc::SYS_setresgid, libc::SYS_setfsuid, libc::SYS_setfsgid,
            libc::SYS_setgroups, libc::SYS_capset,
            libc::SYS_acct, libc::SYS_settimeofday, libc::SYS_clock_settime,
            libc::SYS_mknodat,
        ] {
            emit(JEQ,0,1,syscall as u32);
            emit(RET,0,0,EPERM);
        }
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
            if terminal && libc::prctl(libc::PR_SET_NO_NEW_PRIVS,1 as libc::c_ulong,0 as libc::c_ulong,0 as libc::c_ulong,0 as libc::c_ulong)!=0 {
                return Err(io::Error::last_os_error());
            }
            if libc::fcntl(file.as_raw_fd(), libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos", all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))))]
fn platform_command(_: &Path, _: &Path, _: &str, _: &[PathBuf], _:&[(String,PathBuf,String)], _:bool, _:bool, _:Option<Publication>, _:bool, _:bool, _:Option<std::net::SocketAddrV4>, _:Option<u16>, _ :Option<&Path>, _environment:&crate::terminal_environment::Environment) -> io::Result<Command> {
    Err(denied("SANDBOX_UNAVAILABLE: native sandbox backend is not implemented for this platform"))
}

#[cfg(test)]
mod publication_tests{
    use super::*;
    #[test]fn lan_rejects_nonprivate_virtual_and_zero_port(){
        for value in ["127.0.0.1:8080","8.8.8.8:443","169.254.169.254:80","10.0.2.3:53","192.168.1.1:0","100.64.1.1:80"]{
            assert!(!lan_endpoint_valid(value.parse().unwrap()),"{value}");
        }
        for value in ["192.168.1.2:5432","172.16.0.5:8080","10.20.30.40:443"]{
            assert!(lan_endpoint_valid(value.parse().unwrap()),"{value}");
        }
    }
    #[test]fn publication_rejects_wildcard_and_public_interfaces(){
        for ip in ["0.0.0.0","8.8.8.8","169.254.169.254","127.0.0.2","224.0.0.1"]{assert!(!publication_address_valid(ip.parse().unwrap()),"{ip}");}
        for ip in ["127.0.0.1","10.0.0.2","172.16.0.2","192.168.1.2"]{assert!(publication_address_valid(ip.parse().unwrap()),"{ip}");}
        assert!(Policy::default().publish(Publication{address:std::net::Ipv4Addr::LOCALHOST,port:8080}).is_err());
    }
}
