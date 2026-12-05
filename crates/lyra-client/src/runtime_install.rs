//! Explicit owner-local Windows and Unix provisioning. No project, MCP or peer can invoke
//! npm. Resolve from the official registry, verify integrity-pinned lock
//! entries, install without lifecycle scripts, and publish only after an
//! OS-confined smoke check. Never overwrite an existing selected generation.
use std::{fs,io::{self,Read},path::{Component,Path,PathBuf},process::Stdio,time::Duration};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt,MetadataExt};
#[cfg(windows)]
#[path="runtime-install/windows.rs"]
mod windows;
#[cfg(windows)]
use windows::validate_source;
#[cfg(windows)]
use windows::{check_tree,private_base,npm_command};
#[cfg(any(unix,windows))]
#[path="runtime-install/managed_node.rs"]
mod managed_node;
use serde_json::{Value,json};
use tokio::process::Command;
use lyra_workspace::pi_runtime::{Runtime,Run};

const PACKAGE:&str="@earendil-works/pi-coding-agent";
const REGISTRY:&str="https://registry.npmjs.org/";
const JSON_LIMIT:u64=16*1024*1024;
fn invalid(message:impl Into<String>)->io::Error{io::Error::other(message.into())}

fn version_ok(version:&str)->bool{
    let parts:Vec<_>=version.split('.').collect();
    version.len()<=32&&parts.len()==3&&parts.iter().all(|p|!p.is_empty()&&p.bytes().all(|b|b.is_ascii_digit())&&(p.len()==1||!p.starts_with('0')))
}
fn relative(path:&Path)->bool{
    !path.as_os_str().is_empty()&&path.components().all(|p|matches!(p,Component::Normal(_)))
}
fn read_json(path:&Path)->io::Result<Value>{
    let meta=fs::symlink_metadata(path)?;
    if !meta.is_file()||meta.len()>JSON_LIMIT{return Err(invalid("Invalid runtime JSON"))}
    #[cfg(unix)]
    if meta.nlink()!=1{return Err(invalid("Invalid runtime JSON"))}
    #[cfg(windows)]
    windows::check_regular(path)?;
    let mut bytes=Vec::new();
    fs::File::open(path)?.take(JSON_LIMIT+1).read_to_end(&mut bytes)?;
    if bytes.len() as u64>JSON_LIMIT{return Err(invalid("Runtime JSON exceeds limit"))}
    Ok(serde_json::from_slice(&bytes)?)
}
fn verify_lock(lock:&Value,requested:&str)->io::Result<String>{
    let packages=lock["packages"].as_object().ok_or_else(||invalid("Missing npm package lock table"))?;
    let key=format!("node_modules/{PACKAGE}");
    let version=packages.get(&key).and_then(|p|p["version"].as_str())
        .filter(|v|version_ok(v)&& (requested=="latest"||*v==requested))
        .ok_or_else(||invalid("Official Pi version missing from npm lock"))?;
    for (name,value) in packages{
        if name.is_empty(){continue}
        if !relative(Path::new(name))||!name.starts_with("node_modules/")
            ||value["link"]==true
            ||!value["resolved"].as_str().is_some_and(|url|url.starts_with(REGISTRY))
            ||!value["integrity"].as_str().is_some_and(|hash|hash.starts_with("sha512-")||hash.starts_with("sha1-")){
            return Err(invalid("Runtime dependency is not an integrity-pinned npm registry package"));
        }
    }
    Ok(version.to_owned())
}
fn inspect(root:&Path,version:&str)->io::Result<PathBuf>{
    let package_dir=PathBuf::from("node_modules").join(PACKAGE);
    let package=read_json(&root.join(&package_dir).join("package.json"))?;
    if package["name"]!=PACKAGE||package["version"]!=version{return Err(invalid("Installed Pi package identity mismatch"))}
    let bin=package["bin"].as_str().or_else(||package["bin"]["pi"].as_str())
        .ok_or_else(||invalid("Installed Pi does not declare its CLI"))?;
    let bin=Path::new(bin.strip_prefix("./").unwrap_or(bin));
    if !relative(bin){return Err(invalid("Invalid Pi CLI entrypoint"))}
    let entry=package_dir.join(bin);
    if !root.join(&entry).is_file(){return Err(invalid("Pi CLI entrypoint missing"))}
    Ok(entry)
}
#[cfg(unix)]
fn check_tree(root:&Path)->io::Result<()>{
    let mut pending=vec![root.to_path_buf()];
    let mut count=0usize;
    while let Some(path)=pending.pop(){
        count+=1;
        if count>500_000{return Err(invalid("Runtime tree exceeds file-count limit"))}
        let meta=fs::symlink_metadata(&path)?;
        if meta.uid()!=unsafe{libc::geteuid()}||meta.mode()&0o022!=0{
            return Err(invalid("Runtime files must be owned by the Client owner and not writable by others"));
        }
        if meta.is_dir(){
            for entry in fs::read_dir(path)?{pending.push(entry?.path());}
        }else if !meta.is_file()||meta.nlink()!=1{
            return Err(invalid("Unexpected link or file type in Pi runtime"));
        }
    }
    Ok(())
}
#[cfg(unix)]
fn private_base(data:&Path)->io::Result<PathBuf>{
    let base=super::client_runtime::directory(data)?;
    match fs::DirBuilder::new().mode(0o700).create(&base){
        Ok(())=>{},
        Err(error) if error.kind()==io::ErrorKind::AlreadyExists=>{},
        Err(error)=>return Err(error),
    }
    let meta=fs::symlink_metadata(&base)?;
    if !meta.is_dir()||meta.uid()!=unsafe{libc::geteuid()}||meta.mode()&0o077!=0{
        return Err(invalid("Pi runtime directory must be owner-private"));
    }
    let base=base.canonicalize()?;
    if base.parent()!=data.parent(){return Err(invalid("Pi runtime directory was redirected"))}
    Ok(base)
}
#[cfg(unix)]
fn npm_command(node:&Path,npm:&Path,scratch:&Path,stage:&Path)->io::Result<Command>{
    let bin=node.parent().ok_or_else(||invalid("Missing Node bin directory"))?;
    let path=std::env::join_paths([bin,Path::new("/usr/bin"),Path::new("/bin")]).map_err(io::Error::other)?;
    let mut command=Command::new(node);
    command.env_clear().env("PATH",path).env("HOME",scratch)
        .env("TMPDIR",scratch).env("LANG","C.UTF-8").current_dir(stage)
        .arg(npm)
        .arg("--userconfig").arg(scratch.join("user.npmrc"))
        .arg("--globalconfig").arg(scratch.join("global.npmrc"))
        .arg("--cache").arg(scratch.join("cache"))
        .arg("--prefix").arg(stage)
        .stdin(Stdio::null()).kill_on_drop(true);
    npm_flags(&mut command);
    Ok(command)
}
fn npm_flags(command:&mut Command){
    command.args(["--registry",REGISTRY,"--strict-ssl=true","--global=false","--ignore-scripts","--no-bin-links","--no-audit","--no-fund","--omit=dev","--engine-strict","--fetch-retries=1","--fetch-timeout=60000","--loglevel=warn"]);
}
async fn run(command:&mut Command,log:&fs::File,log_path:&Path,deadline:Duration,label:&str)->io::Result<()>{
    use std::io::Write;
    writeln!(&mut &*log,"\n--- {label} ---")?;
    command.stdout(Stdio::from(log.try_clone()?)).stderr(Stdio::from(log.try_clone()?));
    let mut child=command.spawn()?;
    let status=match tokio::time::timeout(deadline,child.wait()).await{
        Ok(result)=>result?,
        Err(_)=>{let _=child.kill().await;return Err(invalid(format!("{label} timed out. See local log: {}",log_path.display())))}
    };
    if !status.success(){return Err(invalid(format!("{label} failed ({status}). See local log: {}",log_path.display())))}
    Ok(())
}

/// Check the staged runtime using the same OS sandbox as real Pi runs.
/// No raw execution fallback.
async fn smoke(runtime:&Runtime,log:&fs::File,log_path:&Path)->io::Result<()>{
    let stage=crate::pi_stage()?;
    let cwd=stage.path().join("empty");
    fs::create_dir(&cwd)?;
    let run=Run::new(runtime,stage.path(),&cwd,None)?;
    use std::io::Write;
    let cwd=cwd.canonicalize()?;
    for (name,mut command) in [("Node.js",run.version_probe()),("Pi",{let mut c=run.command();c.arg("--version");c})]{
        command.current_dir(&cwd);
        writeln!(&mut &*log,"\n--- Protected {name} startup ---")?;
        let child=run.spawn(&command).map_err(|e|invalid(format!("Protected {name} launch failed: {e}; log: {}",log_path.display())))?;
        let result=tokio::time::timeout(Duration::from_secs(30),child.wait_with_output()).await
            .map_err(|_|invalid(format!("Protected {name} smoke check timed out; log: {}",log_path.display())))??;
        writeln!(&mut &*log,"Exit: {}\nstdout:\n{}\nstderr:\n{}",result.status,String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr))?;
        if !result.status.success()||result.stdout.is_empty(){
            let stderr=String::from_utf8_lossy(&result.stderr);
            let detail:String=stderr.trim().chars().take(1600).collect();
            let detail=if detail.is_empty(){"No stderr emitted".to_owned()}else{detail};
            return Err(invalid(format!("Protected {name} startup failed ({}, sandbox {}): {detail} — log: {}",result.status,runtime.backend(),log_path.display())));
        }
    }
    Ok(())
}
pub(super) async fn install(data:&Path,version:&str)->io::Result<()>{
    install_with_progress(data,version,|_|{}).await
}
#[cfg(unix)]
fn validate_source(root:&Path)->io::Result<(PathBuf,PathBuf,PathBuf)>{
    let canonical=root.canonicalize()?;
    if canonical!=root||!root.is_dir(){return Err(invalid("Managed Node release redirected"))}
    let node=root.join("bin/node");
    let npm=root.join("lib/node_modules/npm/bin/npm-cli.js");
    for path in [&node,&npm]{
        if path.canonicalize()?!=*path||!path.is_file(){return Err(invalid(format!("Invalid managed Node file {}",path.display())))}
    }
    Ok((canonical,node,npm))
}
pub(super) async fn install_with_progress(data:&Path,version:&str,progress:impl Fn(&'static str))->io::Result<()>{
    #[cfg(unix)]
    if unsafe{libc::geteuid()}==0{return Err(invalid("Install Client Pi as the non-root owner"))}
    if version!="latest"&&!version_ok(version){return Err(invalid("Use latest or an exact stable Pi version"))}
    progress("validating");
    let data=data.canonicalize()?;
    let base=private_base(&data)?;
    let (log,log_path)=tempfile::Builder::new().prefix("pi-install-").suffix(".log").tempfile_in(data.join("logs"))?.keep().map_err(|e|e.error)?;
    let scratch=tempfile::Builder::new().prefix("pi-install-").tempdir_in(data.join("pi"))?;
    let (node_version,node,npm)=managed_node::ensure(&base,scratch.path(),&log,&log_path,&progress).await?;
    let staged=tempfile::Builder::new().prefix("install-").tempdir_in(&base)?;
    fs::write(scratch.path().join("user.npmrc"),"")?;
    fs::write(scratch.path().join("global.npmrc"),"")?;
    fs::write(staged.path().join("package.json"),serde_json::to_vec(&json!({
        "name":"lyra-client-managed-pi","version":"1.0.0","private":true,"dependencies":{(PACKAGE):version}
    }))?)?;
    progress("resolving");
    let mut resolve=npm_command(&node,&npm,scratch.path(),staged.path())?;
    run(resolve.args(["install","--package-lock-only"]),&log,&log_path,Duration::from_secs(300),"Resolve official Pi dependencies").await?;
    let lock=read_json(&staged.path().join("package-lock.json"))?;
    let installed=verify_lock(&lock,version)?;
    if super::client_runtime::is_current(&data,&installed,&node_version){
        progress("checking");
        let runtime=super::client_runtime::selected(&data)?;
        smoke(&runtime,&log,&log_path).await?;
        super::pi_runner::probe(&runtime).await.map_err(|e|invalid(format!("Protected Pi extension startup failed: {e}; log: {}",log_path.display())))?;
        drop(log);let _=fs::remove_file(log_path);return Ok(())
    }
    progress("installing");
    let mut install=npm_command(&node,&npm,scratch.path(),staged.path())?;
    run(install.arg("ci"),&log,&log_path,Duration::from_secs(600),"Install locked Pi dependencies").await?;
    if read_json(&staged.path().join("package-lock.json"))?!=lock{
        return Err(invalid("npm changed the validated dependency lock"));
    }
    progress("verifying");
    check_tree(staged.path())?;
    let entry=inspect(staged.path(),&installed)?;
    #[cfg(windows)]
    windows::prepare_runtime(staged.path(),scratch.path(),&log,&log_path).await?;
    let runtime=Runtime::new_managed(staged.path().to_path_buf(),entry.clone(),&data,&node_version)?;
    progress("checking");
    smoke(&runtime,&log,&log_path).await?;
    super::pi_runner::probe(&runtime).await.map_err(|e|invalid(format!("Protected Pi extension startup failed: {e}; log: {}",log_path.display())))?;
    let mut random=[0u8;16];getrandom::fill(&mut random).map_err(|e|invalid(e.to_string()))?;
    let suffix:String=random.iter().map(|b|format!("{b:02x}")).collect();
    let generation=format!("pi-{installed}-{suffix}");
    let destination=base.join(&generation);
    if destination.exists(){return Err(invalid("Runtime destination collision"))}
    fs::rename(staged.path(),&destination)?;
    // A failed selection leaves the old selection untouched. The published
    // generation is not used until explicit selection succeeds.
    progress("publishing");
    super::client_runtime::select_generation(&data,generation,entry,Some(node_version))?;
    drop(log);
    let _=fs::remove_file(log_path);
    Ok(())
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn lock_rejects_external_dependencies_and_wrong_versions(){
        let key=format!("node_modules/{PACKAGE}");
        let mut lock=json!({"packages":{"":{},(key.clone()):{"version":"1.2.3","resolved":"https://registry.npmjs.org/pi/-/pi-1.2.3.tgz","integrity":"sha512-test"}}});
        assert_eq!(verify_lock(&lock,"latest").unwrap(),"1.2.3");
        assert!(verify_lock(&lock,"2.0.0").is_err());
        for resolved in ["file:../project","https://example.org/pi.tgz","https://registry.npmjs.org.evil.test/pi.tgz"]{
            lock["packages"][&key]["resolved"]=json!(resolved);
            assert!(verify_lock(&lock,"latest").is_err());
        }
    }
    #[test]fn version_and_entry_are_not_paths_or_shell_arguments(){
        assert!(version_ok("1.2.3"));
        for value in ["latest","1.02.3","1.2.3;exit","../1.2.3","1.2.3-beta"]{assert!(!version_ok(value))}
        assert!(!relative(Path::new("../bin/pi")));
        assert!(!relative(Path::new("/bin/pi")));
    }
}
