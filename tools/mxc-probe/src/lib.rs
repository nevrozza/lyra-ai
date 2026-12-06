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
    pub host_network: bool,
    #[serde(default)]
    pub environment: Vec<(String,String)>,
    #[serde(default)]
    pub read_roots: Vec<PathBuf>,
    #[serde(default)]
    pub write_roots: Vec<PathBuf>,
    #[serde(default)]
    pub private_roots: Vec<PathBuf>,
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
    config.capabilities=vec!["registryRead".into()];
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

pub fn host_network_available()->Result<bool>{
    if !native_available()?{return Ok(false)}
    let mut request=ContainerRequest::new("cmd.exe /d /c exit 0");
    request.containment=Containment::ProcessContainer(ProcessContainerConfig::default());
    request.network=Some(network::host_network());
    let probe=v1::probe(Some(&request))?;
    Ok(probe.probes.base_container_api_present&&probe.error.is_none())
}

pub fn launch_request(spec: &LaunchSpec) -> Result<ContainerRequest> {
    if spec.host_network&&spec.internet{return Err("Conflicting MXC network modes".into())}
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
    let mut request=build_request(&system, &spec.roots, &spec.scratch, encoded_powershell(&powershell, &script),
        spec.writable, spec.timeout_ms, spec.internet)?;
    if spec.host_network{request.network=Some(network::host_network());}
    let fs=request.filesystem.as_mut().ok_or("Missing filesystem policy")?;
    let env=request.environment.as_mut().ok_or("Missing workload environment")?;
    if spec.read_roots.len()>128 || spec.write_roots.len()>16 || spec.environment.len()>128 || spec.private_roots.len()>8{
        return Err("Oversized MXC environment policy".into());
    }
    let private=spec.private_roots.iter().map(|p|directory(p)).collect::<Result<Vec<_>>>()?;
    let system=directory(&system)?;
    for root in &spec.read_roots{
        let root=directory(root)?;
        if private.iter().any(|p|overlap(p,&root)){return Err("Tool path overlaps private MXC state".into());}
        // The system grant and already authorized project roots need no
        // duplicate child grants. Never broaden a narrower project grant.
        if fs.readonly_paths.iter().chain(&fs.readwrite_paths)
            .any(|p|Path::new(&root.to_uppercase()).starts_with(Path::new(&p.to_uppercase()))){continue;}
        if fs.readonly_paths.iter().chain(&fs.readwrite_paths).any(|p|overlap(p,&root)) || overlap(&system,&root){
            return Err("Overlapping MXC read scope".into());
        }
        fs.readonly_paths.push(root);
    }
    if !spec.writable&&!spec.write_roots.is_empty(){return Err("Read-only command cannot share writable caches".into());}
    for root in &spec.write_roots{
        let root=directory(root)?;
        if private.iter().any(|p|overlap(p,&root)) || fs.readonly_paths.iter().chain(&fs.readwrite_paths).any(|p|overlap(p,&root)){
            return Err("Shared cache overlaps another MXC scope".into());
        }
        fs.readwrite_paths.push(root);
    }
    // PSEC applies explicit denied paths ahead of implicit package ACLs.
    // The existing command scratch is the one intentional writable child
    // of Client data. Require native deny support, never fall back.
    for root in private{
        if spec.roots.iter().any(|p|path_string(p).map_or(true,|p|overlap(&root,&p))){return Err("Private root overlaps project".into());}
        fs.denied_paths.push(root);
    }
    for (key,value) in &spec.environment{
        let upper=key.to_ascii_uppercase();
        if upper.is_empty() || upper.contains(['=','\0']) || value.contains('\0')
            || ["TEMP","TMP","TMPDIR","SYSTEMROOT","WINDIR"].contains(&upper.as_str())
            || upper.starts_with("LYRA_") || upper.starts_with("LD_") || upper.starts_with("DYLD_")
            || ["KEY","TOKEN","SECRET","PASSWORD"].iter().any(|s|upper.contains(s)) {
            continue;
        }
        env.retain(|(k,_)|!k.eq_ignore_ascii_case(key));
        env.push((key.clone(),value.clone()));
    }
    Ok(request)
}


#[cfg(test)]
mod environment_tests{
    use super::*;
    #[test]
    fn host_environment_and_private_deny_are_translated_without_inheritance(){
        let t=tempfile::tempdir().unwrap();
        let data=t.path().join("private");
        let scratch=data.join("scratch");
        let project=t.path().join("project");
        let tools=t.path().join("tools");
        for p in [&scratch,&project,&tools]{std::fs::create_dir_all(p).unwrap();}
        let mut spec=LaunchSpec{
            roots:vec![project.clone()],scratch:scratch.clone(),script:"exit 0".into(),
            writable:true,timeout_ms:2000,internet:false,host_network:false,
            environment:vec![("PATH".into(),path_string(&tools).unwrap()),("HOME".into(),path_string(t.path()).unwrap()),
                ("LYRA_CLIENT_TOKEN".into(),"hidden".into()),("TEMP".into(),"bad".into())],
            read_roots:vec![tools.clone()],write_roots:vec![],private_roots:vec![data.clone()],
        };
        let request=launch_request(&spec).unwrap();
        let fs=request.filesystem.unwrap();
        assert!(fs.readonly_paths.contains(&path_string(&tools).unwrap()));
        assert!(fs.readwrite_paths.contains(&path_string(&scratch).unwrap()));
        assert!(fs.denied_paths.contains(&path_string(&data).unwrap()));
        let env=request.environment.unwrap();
        assert!(env.iter().any(|(k,v)|k=="PATH"&&v==&path_string(&tools).unwrap()));
        assert!(env.iter().any(|(k,v)|k=="TEMP"&&v==&path_string(&scratch).unwrap()));
        assert!(!env.iter().any(|(k,_)|k=="LYRA_CLIENT_TOKEN"));
        assert_eq!(request.inherit_default_environment,Some(false));
        spec.read_roots.push(data);
        assert!(launch_request(&spec).is_err());
        spec.read_roots.clear();
        spec.write_roots.push(tools.clone());
        let fs=launch_request(&spec).unwrap().filesystem.unwrap();
        assert!(fs.readwrite_paths.contains(&path_string(&tools).unwrap()));
        spec.writable=false;
        assert!(launch_request(&spec).is_err());
    }
}
