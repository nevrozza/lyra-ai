//! Shared native MXC policy for the disposable probe and the candidate launcher.
//! Nothing here is an authorization boundary: the caller must authorize and
//! pin the project roots. No host ACLs, users, services or copies are created.
#![cfg(windows)]

use base64::{Engine as _, engine::general_purpose::STANDARD};
use mxc_sdk::v1::{
    self, ContainerRequest, Containment, FilesystemPolicy, UiPolicy,
    configs::{ProcessContainerConfig, ProcessContainerUi, ProcessContainerUiIsolation},
};
mod network;
use serde::{Deserialize, Serialize};
use std::{error::Error, path::{Path, PathBuf}};

#[link(name = "advapi32")]
unsafe extern "system" {}

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;
pub const REQUEST_ENV: &str = "LYRA_MXC_REQUEST";
pub const START_GATE: u8 = 0x4c;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchSpec {
    pub roots: Vec<PathBuf>,
    pub scratch: PathBuf,
    pub script: String,
    pub writable: bool,
    pub timeout_ms: u32,
    #[serde(default)]
    pub internet: bool,
    #[serde(default)]
    pub tools: Vec<Toolchain>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Toolchain {
    root: PathBuf,
    bin: PathBuf,
    java: bool,
}

pub fn path_string(path: &Path) -> Result<String> {
    let path = path.canonicalize()?;
    let path = path.to_str().ok_or("Non-Unicode path")?;
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    if path.as_bytes().get(1) != Some(&b':') || !Path::new(path).is_absolute() {
        return Err("MXC requires local DOS paths".into());
    }
    Ok(path.to_owned())
}

fn directory(path: &Path) -> Result<String> {
    let native = path_string(path)?;
    if !Path::new(&native).is_dir() || Path::new(&native).parent().is_none() {
        return Err("Expected a dedicated existing directory".into());
    }
    Ok(native)
}

fn overlap(a: &str, b: &str) -> bool {
    let a = PathBuf::from(a.to_uppercase());
    let b = PathBuf::from(b.to_uppercase());
    a.starts_with(&b) || b.starts_with(&a)
}

pub fn encoded_powershell(exe: &str, script: &str) -> String {
    let bytes = script.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>();
    format!("\"{exe}\" -NoLogo -NoProfile -NonInteractive -EncodedCommand {}", STANDARD.encode(bytes))
}

pub fn native_available() -> Result<bool> {
    let probe = v1::probe(None)?;
    if !probe.probes.base_container_api_present { return Ok(false); }
    if probe.error.is_some() {
        return Err(format!("Native probe rejected: {:?}", probe.error).into());
    }
    Ok(true)
}

pub fn require_native(request: &ContainerRequest) -> Result<()> {
    let probe = v1::probe(Some(request))?;
    if !probe.probes.base_container_api_present || probe.error.is_some() {
        return Err(format!("Native PSEC rejected the exact policy: {:?}", probe.error).into());
    }
    Ok(())
}

pub fn build_request(system: &Path, roots: &[PathBuf], scratch: &Path, command: String,
                     writable: bool, timeout_ms: u32, internet: bool) -> Result<ContainerRequest> {
    if roots.is_empty() || roots.len() > 8 || timeout_ms == 0 || timeout_ms > 3_600_000 {
        return Err("Invalid root count or timeout".into());
    }
    let system = directory(system)?;
    let scratch = directory(scratch)?;
    let mut scoped = Vec::with_capacity(roots.len());
    for path in roots {
        let root = directory(path)?;
        if overlap(&root, &system) || overlap(&root, &scratch)
            || scoped.iter().any(|other: &String| overlap(other, &root)) {
            return Err("Overlapping MXC scopes".into());
        }
        scoped.push(root);
    }
    if overlap(&system, &scratch) { return Err("Scratch overlaps SystemRoot".into()); }
    let cwd = scoped[0].clone();
    let mut config = ProcessContainerConfig::default();
    let mut ui = ProcessContainerUi::default();
    ui.isolation = ProcessContainerUiIsolation::Desktop;
    config.ui = Some(ui);
    let mut read = vec![system.clone()];
    let mut write = vec![scratch.clone()];
    if writable { write.extend(scoped); } else { read.extend(scoped); }
    Ok(ContainerRequest {
        containment: Containment::ProcessContainer(config),
        working_directory: Some(cwd),
        environment: Some(vec![
            ("SystemRoot".into(), system.clone()),
            ("WINDIR".into(), system.clone()),
            ("PATH".into(), format!(r"{}\System32;{}\System32\WindowsPowerShell\v1.0", system, system)),
            ("TEMP".into(), scratch.clone()),
            ("TMP".into(), scratch.clone()),
            ("USERPROFILE".into(), scratch),
        ]),
        inherit_default_environment: Some(false),
        filesystem: Some(FilesystemPolicy {
            readonly_paths: read, readwrite_paths: write, clear_policy_on_exit: Some(true),
            ..Default::default()
        }),
        network: Some(network::build(internet)?),
        ui: Some(UiPolicy { disable: false, ..Default::default() }),
        timeout_ms: Some(timeout_ms),
        ..ContainerRequest::new(command)
    })
}

pub fn internet_available() -> Result<bool> {
    if !native_available()? { return Ok(false); }
    // Probe the actual requested WFP rule shape without starting any process.
    let mut request = ContainerRequest::new("cmd.exe /d /c exit 0");
    request.containment = Containment::ProcessContainer(ProcessContainerConfig::default());
    request.network = Some(network::build(true)?);
    let probe = v1::probe(Some(&request))?;
    Ok(probe.probes.base_container_api_present && probe.error.is_none())
}

pub fn launch_request(spec: &LaunchSpec) -> Result<ContainerRequest> {
    if spec.script.trim().is_empty() || spec.script.len() > 4000 || spec.script.contains('\0') {
        return Err("Invalid MXC command".into());
    }
    let system = PathBuf::from(std::env::var_os("SystemRoot").ok_or("Missing SystemRoot")?);
    let powershell = path_string(&system.join("System32/WindowsPowerShell/v1.0/powershell.exe"))?;
    // Match the existing Windows terminal's UTF-8 output and exit-code contract.
    let script = format!(
        "[Console]::InputEncoding = [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); \
        $OutputEncoding = [Console]::OutputEncoding; & {{\n{}\n}}; \
        $succeeded = $?; if ($LASTEXITCODE) {{ exit $LASTEXITCODE }}; if (!$succeeded) {{ exit 1 }}",
        spec.script
    );
    let mut request = build_request(&system, &spec.roots, &spec.scratch, encoded_powershell(&powershell, &script),
        spec.writable, spec.timeout_ms, spec.internet)?;
    let filesystem=request.filesystem.as_mut().ok_or("Missing filesystem policy")?;
    let environment=request.environment.as_mut().ok_or("Missing environment")?;
    if spec.tools.len()>24 { return Err("Too many toolchain roots".into()); }
    let mut path=environment.iter().find(|(k,_)|k=="PATH").ok_or("Missing PATH")?.1.clone();
    let scratch=directory(&spec.scratch)?;
    let mut java_home=None;
    for tool in &spec.tools {
        let root=directory(&tool.root)?;
        let bin=directory(&tool.bin)?;
        if root.contains(';') || bin.contains(';') ||
            !Path::new(&bin.to_uppercase()).starts_with(Path::new(&root.to_uppercase())) ||
            filesystem.readonly_paths.iter().chain(&filesystem.readwrite_paths).any(|p|overlap(p,&root)) {
            return Err("Invalid or overlapping toolchain grant".into());
        }
        if tool.java && java_home.is_none(){java_home=Some(root.clone());}
        filesystem.readonly_paths.push(root);
        path.push(';');path.push_str(&bin);
    }
    environment.iter_mut().find(|(k,_)|k=="PATH").ok_or("Missing PATH")?.1=path;
    if let Some(java)=java_home{environment.push(("JAVA_HOME".into(),java));}
    // Avoid inheriting tokens, user config, package-manager credentials or
    // mutable host caches. These command-local directories are disposable.
    for (name, relative) in [
        ("CARGO_HOME","cargo"),("RUSTUP_HOME","rustup"),("GRADLE_USER_HOME","gradle"),("NPM_CONFIG_CACHE","npm"),
        ("PIP_CACHE_DIR","pip"),("APPDATA","appdata"),("LOCALAPPDATA","localappdata")
    ]{
        let dir=Path::new(&scratch).join(relative);
        std::fs::create_dir_all(&dir)?;
        environment.push((name.into(),path_string(&dir)?));
    }
    environment.push(("PYTHONNOUSERSITE".into(),"1".into()));
    environment.push(("HOME".into(),scratch));
    Ok(request)
}


#[cfg(test)]
mod toolchain_tests {
    use super::*;
    #[test]
    fn tools_are_read_only_and_profile_is_redirected() {
        let t=tempfile::tempdir().unwrap();
        let project=t.path().join("project");
        let scratch=t.path().join("scratch");
        let sdk=t.path().join("jdk");
        let bin=sdk.join("bin");
        for p in [&project,&scratch,&bin]{std::fs::create_dir_all(p).unwrap();}
        let mut spec=LaunchSpec {
            roots:vec![project.clone()],scratch:scratch.clone(),script:"exit 0".into(),
            writable:true,timeout_ms:2000,internet:false,
            tools:vec![Toolchain{root:sdk.clone(),bin:bin.clone(),java:true}],
        };
        let request=launch_request(&spec).unwrap();
        let fs=request.filesystem.unwrap();
        let sdk_path=directory(&sdk).unwrap();
        assert!(fs.readonly_paths.contains(&sdk_path));
        assert!(!fs.readwrite_paths.contains(&sdk_path));
        let env=request.environment.unwrap();
        assert!(env.iter().any(|(k,v)|k=="JAVA_HOME"&&v==&sdk_path));
        assert!(env.iter().any(|(k,v)|k=="PATH"&&v.split(';').any(|p|p==directory(&bin).unwrap())));
        assert!(env.iter().any(|(k,v)|k=="USERPROFILE"&&v==&directory(&scratch).unwrap()));
        assert_eq!(request.inherit_default_environment,Some(false));
        // A toolchain grant must never overlap project or scratch.
        spec.tools[0]=Toolchain{root:project.clone(),bin:project,java:false};
        assert!(launch_request(&spec).is_err());
    }
}
