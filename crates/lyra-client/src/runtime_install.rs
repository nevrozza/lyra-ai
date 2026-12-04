//! Explicit owner-local Windows and Unix provisioning. No project, MCP or peer can invoke
//! npm. Resolve from the official registry, verify integrity-pinned lock
//! entries, install without lifecycle scripts, and publish only after an
//! OS-confined smoke check. Never overwrite an existing selected generation.
use std::{fs,io::{self,Read},path::{Component,Path,PathBuf},process::Stdio,time::Duration};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt,MetadataExt,PermissionsExt};
#[cfg(windows)]
#[path="runtime-install/windows.rs"]
mod windows;
#[cfg(windows)]
pub(super) use windows::{validate_source,candidates};
#[cfg(windows)]
use windows::{check_tree,private_base,npm_command};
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
/// No raw execution fallback: incompatible Node builds must be replaced
/// with an official standalone Node distribution.
async fn smoke(runtime:&Runtime)->io::Result<()>{
    let stage=crate::pi_stage()?;
    let cwd=stage.path().join("empty");
    fs::create_dir(&cwd)?;
    let run=Run::new(runtime,stage.path(),&cwd,None)?;
    let mut command=run.command();
    command.current_dir(cwd.canonicalize()?).arg("--version");
    let child=run.spawn(&command)?;
    let result=tokio::time::timeout(Duration::from_secs(30),child.wait_with_output()).await
        .map_err(|_|invalid("Protected Pi smoke check timed out"))??;
    if !result.status.success()||result.stdout.is_empty(){
        return Err(invalid(format!("Protected Pi could not start ({}) — use an official standalone Node distribution compatible with this host",result.status)));
    }
    Ok(())
}
pub(super) async fn install(data:&Path,node_root:&Path,version:&str)->io::Result<()>{
    install_with_progress(data,node_root,version,|_|{}).await
}
#[cfg(unix)]
fn resolve_node_root(node_root:&Path)->io::Result<PathBuf>{
    if !node_root.is_absolute(){return Err(invalid("Use an absolute trusted Node distribution path"))}
    let supplied=node_root.canonicalize().map_err(|e|invalid(format!("Cannot resolve Node.js path {}: {e}",node_root.display())))?;
    let node=if supplied.is_file()&&(node_root.file_name().is_some_and(|name|name=="node")||supplied.file_name().is_some_and(|name|name=="node")){
        Some(supplied.clone())
    }else if supplied.is_dir()&&supplied.file_name().is_some_and(|name|name=="bin"){
        Some(supplied.join("node").canonicalize().map_err(|e|invalid(format!("Missing Node.js executable in {}: {e}",supplied.display())))?)
    }else{None};
    if let Some(node)=node{
        return node.parent().filter(|bin|bin.file_name().is_some_and(|name|name=="bin"))
            .and_then(Path::parent).map(Path::to_path_buf).ok_or_else(||invalid("Node executable must belong to a distribution containing bin/node and npm"))
    }
    Ok(supplied)
}
#[cfg(unix)]
fn homebrew_prefix(root:&Path)->Option<&Path>{
    // Only recognize a Node keg under a standard macOS Homebrew prefix.
    // Never broaden a custom distribution's trust root to its ancestors.
    for prefix in [Path::new("/opt/homebrew"),Path::new("/usr/local")]{
        if let Ok(keg)=root.strip_prefix(prefix.join("Cellar")){
            let mut parts=keg.components();
            let formula=parts.next().and_then(|part|match part{
                Component::Normal(name)=>name.to_str(),_=>None,
            });
            let is_node=formula.is_some_and(|name|name=="node"||name.strip_prefix("node@")
                .is_some_and(|major|!major.is_empty()&&major.bytes().all(|b|b.is_ascii_digit())));
            if is_node&&matches!(parts.next(),Some(Component::Normal(_)))&&parts.next().is_none(){
                return Some(prefix);
            }
        }
    }
    None
}
#[cfg(unix)]
fn resolve_npm_cli(root:&Path,brew:Option<&Path>)->io::Result<PathBuf>{
    let mut candidates=vec![root.join("lib/node_modules/npm/bin/npm-cli.js")];
    let shared=brew.map(|prefix|prefix.join("lib/node_modules/npm"));
    if let Some(prefix)=brew{
        candidates.push(root.join("libexec/lib/node_modules/npm/bin/npm-cli.js"));
        candidates.push(root.join("bin/npm"));
        candidates.push(prefix.join("lib/node_modules/npm/bin/npm-cli.js"));
        candidates.push(prefix.join("bin/npm"));
    }
    for candidate in candidates{
        let npm=match candidate.canonicalize(){
            Ok(path)=>path,
            Err(error) if error.kind()==io::ErrorKind::NotFound=>continue,
            Err(error)=>return Err(error),
        };
        // npm may live in Homebrew's shared npm directory or in this exact
        // keg, but may not redirect to another keg or an arbitrary project.
        if npm.file_name().is_some_and(|name|name=="npm-cli.js")&&npm.is_file()
            &&(npm.starts_with(root)||shared.as_ref().is_some_and(|dir|npm.starts_with(dir))){
            return Ok(npm);
        }
        return Err(invalid("npm CLI is outside the trusted Node distribution or Homebrew npm directory"));
    }
    Err(invalid(format!("Missing npm CLI in {}",root.display())))
}
#[cfg(unix)]
pub(super) fn validate_source(node_root:&Path)->io::Result<(PathBuf,PathBuf,PathBuf)>{
    let root=resolve_node_root(node_root)?;
    let node=root.join("bin/node").canonicalize().map_err(|e|invalid(format!("Missing bin/node in {}: {e}",root.display())))?;
    let npm=resolve_npm_cli(&root,homebrew_prefix(&root))?;
    if !node.starts_with(&root)||!node.is_file(){
        return Err(invalid("Node must be contained in the trusted distribution root"));
    }
    let uid=unsafe{libc::geteuid()};
    for path in [&node,&npm]{
        for ancestor in path.ancestors(){
            let meta=fs::metadata(ancestor)?;
            if (meta.uid()!=0&&meta.uid()!=uid)||meta.mode()&0o022!=0{
                return Err(invalid(format!("Untrusted Node distribution path {} (uid {}, mode {:o}); choose a private or system installation",ancestor.display(),meta.uid(),meta.mode()&0o777)));
            }
        }
    }
    Ok((root,node,npm))
}
// Homebrew is a version selector on macOS, not a trusted executable source.
// Its standard shared prefix and linked dylibs must not become readable
// or executable in the Pi sandbox. Provision the matching upstream archive.
#[cfg(target_os="macos")]
fn homebrew_version(root:&Path)->Option<&str>{
    homebrew_prefix(root)?;
    let keg=root.file_name()?.to_str()?;
    let (version,revision)=keg.split_once('_').map_or((keg,None),|(v,r)|(v,Some(r)));
    if version_ok(version)&&revision.is_none_or(|r|!r.is_empty()&&r.bytes().all(|b|b.is_ascii_digit())){Some(version)}else{None}
}
#[cfg(target_os="macos")]
fn checksum_for(manifest:&str,filename:&str)->io::Result<String>{
    let mut matching=manifest.lines().filter_map(|line|{
        let mut fields=line.split_whitespace();
        let hash=fields.next()?;
        let name=fields.next()?;
        (name==filename&&fields.next().is_none()).then_some(hash)
    });
    let hash=matching.next().filter(|h|h.len()==64&&h.bytes().all(|b|b.is_ascii_hexdigit()))
        .ok_or_else(||invalid("Official Node archive checksum missing or invalid"))?;
    if matching.next().is_some(){return Err(invalid("Duplicate official Node archive checksum"))}
    Ok(hash.to_ascii_lowercase())
}
#[cfg(target_os="macos")]
async fn official_node(version:&str,scratch:&Path,log:&fs::File,log_path:&Path)->io::Result<(PathBuf,PathBuf)>{
    use sha2::{Digest,Sha256};
    if !version_ok(version){return Err(invalid("Invalid Homebrew Node version"))}
    let arch=match std::env::consts::ARCH{"aarch64"=>"arm64","x86_64"=>"x64",_=>return Err(invalid("Unsupported macOS Node architecture"))};
    let name=format!("node-v{version}-darwin-{arch}");
    let archive_name=format!("{name}.tar.gz");
    let archive=scratch.join(&archive_name);
    let manifest=scratch.join("SHASUMS256.txt");
    let base=format!("https://nodejs.org/dist/v{version}");
    for (filename,destination,limit) in [("SHASUMS256.txt",&manifest,"65536"),(archive_name.as_str(),&archive,"268435456")]{
        let mut download=Command::new("/usr/bin/curl");
        download.env_clear().env("PATH","/usr/bin:/bin").env("HOME",scratch)
            .arg("--disable").args(["--fail","--silent","--show-error","--proto","=https","--max-filesize",limit,"--connect-timeout","20","--max-time","240","--output"])
            .arg(destination).arg(format!("{base}/{filename}")).stdin(Stdio::null()).kill_on_drop(true);
        run(&mut download,log,log_path,Duration::from_secs(250),"Download official Node.js distribution").await?;
    }
    if fs::metadata(&manifest)?.len()>65536||fs::metadata(&archive)?.len()>268435456{return Err(invalid("Official Node download exceeds size limit"))}
    let expected=checksum_for(&fs::read_to_string(&manifest)?,&archive_name)?;
    let mut input=fs::File::open(&archive)?;
    let mut sha=Sha256::new();
    let mut buffer=[0u8;65536];
    loop{let n=input.read(&mut buffer)?;if n==0{break}sha.update(&buffer[..n]);}
    if format!("{:x}",sha.finalize())!=expected{return Err(invalid("Official Node archive SHA-256 mismatch"))}
    let mut extract=Command::new("/usr/bin/tar");
    extract.env_clear().env("PATH","/usr/bin:/bin").env("HOME",scratch)
        .arg("-xzf").arg(&archive).arg("-C").arg(scratch).arg(&name)
        .stdin(Stdio::null()).kill_on_drop(true);
    run(&mut extract,log,log_path,Duration::from_secs(120),"Extract verified Node.js distribution").await?;
    let root=scratch.join(&name).canonicalize()?;
    if root.parent()!=Some(scratch.canonicalize()?.as_path()){return Err(invalid("Official Node extraction redirected"))}
    let node=root.join("bin/node").canonicalize()?;
    if !node.starts_with(&root)||!node.is_file(){return Err(invalid("Official Node executable missing"))}
    let npm=resolve_npm_cli(&root,None)?;
    Ok((node,npm))
}
#[cfg(unix)]
pub(super) fn candidates()->Vec<PathBuf>{
    // These are suggestions only; never execute a binary discovered in PATH
    // until the local owner confirms the resolved distribution.
    let mut roots=vec![PathBuf::from("/opt/homebrew/opt/node"),PathBuf::from("/usr/local"),PathBuf::from("/usr")];
    if let Some(path)=std::env::var_os("PATH"){
        for bin in std::env::split_paths(&path).take(64){
            roots.push(bin.join("node"));
        }
    }
    // GUI launches do not necessarily inherit the interactive shell's PATH.
    roots.extend([PathBuf::from("/opt/homebrew/bin/node"),PathBuf::from("/usr/local/bin/node")]);
    if let Some(home)=std::env::var_os("HOME"){
        let home=PathBuf::from(home);
        for (dir,child) in [(home.join(".nvm/versions/node"),""),(home.join(".local/share/fnm/node-versions"),"installation")]{
            if let Ok(entries)=fs::read_dir(dir){
                for entry in entries.flatten().take(64){roots.push(entry.path().join(child));}
            }
        }
    }
    let mut result=Vec::new();
    for root in roots{
        #[cfg(target_os="macos")]
        if let Ok(resolved)=resolve_node_root(&root){
            if homebrew_version(&resolved).is_some()&&resolved.join("bin/node").is_file(){
                if !result.contains(&resolved){result.push(resolved);}
                continue;
            }
        }
        if let Ok((root,_,_))=validate_source(&root){
            if !result.contains(&root){result.push(root);}
        }
    }
    result
}
pub(super) async fn install_with_progress(data:&Path,node_root:&Path,version:&str,progress:impl Fn(&'static str))->io::Result<()>{
    #[cfg(unix)]
    if unsafe{libc::geteuid()}==0{return Err(invalid("Install Client Pi as the non-root owner"))}
    if version!="latest"&&!version_ok(version){return Err(invalid("Use latest or an exact stable Pi version"))}
    progress("validating");
    #[cfg(target_os="macos")]
    let brew_version=homebrew_version(&resolve_node_root(node_root)?).map(str::to_owned);
    #[cfg(not(target_os="macos"))]
    let (_,node,npm)=validate_source(node_root)?;
    let data=data.canonicalize()?;
    let base=private_base(&data)?;
    let (log,log_path)=tempfile::Builder::new().prefix("pi-install-").suffix(".log").tempfile_in(data.join("logs"))?.keep().map_err(|e|e.error)?;
    let scratch=tempfile::Builder::new().prefix("pi-install-").tempdir_in(data.join("pi"))?;
    let staged=tempfile::Builder::new().prefix("install-").tempdir_in(&base)?;
    #[cfg(target_os="macos")]
    let (node,npm)=if let Some(version)=brew_version{
        progress("downloading_node");
        official_node(&version,scratch.path(),&log,&log_path).await?
    }else{
        let (_,node,npm)=validate_source(node_root)?;
        (node,npm)
    };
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
    progress("installing");
    let mut install=npm_command(&node,&npm,scratch.path(),staged.path())?;
    run(install.arg("ci"),&log,&log_path,Duration::from_secs(600),"Install locked Pi dependencies").await?;
    if read_json(&staged.path().join("package-lock.json"))?!=lock{
        return Err(invalid("npm changed the validated dependency lock"));
    }
    let target=staged.path().join(if cfg!(windows){"node.exe"}else{"node"});
    let mut source=fs::File::open(&node)?;
    let mut output=fs::OpenOptions::new().write(true).create_new(true).open(&target)?;
    io::copy(&mut source,&mut output)?;
    output.sync_all()?;
    drop(output);
    #[cfg(unix)]
    fs::set_permissions(&target,fs::Permissions::from_mode(0o700))?;
    progress("verifying");
    check_tree(staged.path())?;
    let entry=inspect(staged.path(),&installed)?;
    #[cfg(windows)]
    windows::prepare_runtime(staged.path(),scratch.path(),&log,&log_path).await?;
    let runtime=Runtime::new(staged.path().to_path_buf(),entry.clone(),&data)?;
    progress("checking");
    smoke(&runtime).await?;
    super::pi_runner::probe(&runtime).await?;
    let mut random=[0u8;16];getrandom::fill(&mut random).map_err(|e|invalid(e.to_string()))?;
    let suffix:String=random.iter().map(|b|format!("{b:02x}")).collect();
    let generation=format!("pi-{installed}-{suffix}");
    let destination=base.join(&generation);
    if destination.exists(){return Err(invalid("Runtime destination collision"))}
    fs::rename(staged.path(),&destination)?;
    // A failed selection leaves the old selection untouched. The published
    // generation is not used until explicit selection succeeds.
    progress("publishing");
    super::client_runtime::select(&data,generation,entry)?;
    drop(log);
    let _=fs::remove_file(log_path);
    Ok(())
}

#[cfg(test)]
mod tests{
    use super::*;
    #[cfg(unix)]
    #[test]fn node_path_resolves_distribution_and_symlink_without_executing(){
        use std::os::unix::fs::symlink;
        let temp=tempfile::tempdir().unwrap();
        let base=temp.path().canonicalize().unwrap();
        let root=base.join("node-dist");let bin=root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("node"),b"not an executable").unwrap();
        let global=base.join("global/bin");fs::create_dir_all(&global).unwrap();
        symlink(bin.join("node"),global.join("node")).unwrap();
        for path in [&root,&bin,&bin.join("node"),&global,&global.join("node")]{
            assert_eq!(resolve_node_root(path).unwrap(),root);
        }
        assert!(resolve_node_root(Path::new("node")).is_err());
        assert!(resolve_node_root(&base.join("missing")).is_err());
        // Root normalization is not sufficient to trust a distribution.
        assert!(validate_source(&root).is_err());
    }
    #[cfg(unix)]
    #[test]fn homebrew_prefix_only_recognizes_standard_node_kegs(){
        for root in ["/opt/homebrew/Cellar/node/25.6.1","/usr/local/Cellar/node@22/22.15.0"]{
            assert!(homebrew_prefix(Path::new(root)).is_some());
        }
        for root in ["/tmp/Cellar/node/25.6.1","/opt/homebrew/Cellar/other/1.0","/opt/homebrew/Cellar/node/25.6.1/bin","/opt/homebrew/Cellar/node@evil/1.0"]{
            assert!(homebrew_prefix(Path::new(root)).is_none());
        }
    }
    #[cfg(unix)]
    #[test]fn homebrew_npm_layouts_and_external_redirects(){
        use std::os::unix::fs::symlink;
        let temp=tempfile::tempdir().unwrap();
        let prefix=temp.path().canonicalize().unwrap();
        let root=prefix.join("Cellar/node/25.6.1");
        let bin=root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let shared=prefix.join("lib/node_modules/npm/bin/npm-cli.js");
        fs::create_dir_all(shared.parent().unwrap()).unwrap();
        fs::write(&shared,b"npm").unwrap();
        assert_eq!(resolve_npm_cli(&root,Some(&prefix)).unwrap(),shared);
        assert!(resolve_npm_cli(&root,None).is_err());
        fs::remove_file(&shared).unwrap();
        let bundled=root.join("libexec/lib/node_modules/npm/bin/npm-cli.js");
        fs::create_dir_all(bundled.parent().unwrap()).unwrap();
        fs::write(&bundled,b"npm").unwrap();
        symlink(&bundled,bin.join("npm")).unwrap();
        assert_eq!(resolve_npm_cli(&root,Some(&prefix)).unwrap(),bundled);
        fs::remove_file(&bundled).unwrap();
        fs::remove_file(bin.join("npm")).unwrap();
        let external=prefix.join("project/npm-cli.js");
        fs::create_dir_all(external.parent().unwrap()).unwrap();
        fs::write(&external,b"untrusted").unwrap();
        symlink(&external,&shared).unwrap();
        assert!(resolve_npm_cli(&root,Some(&prefix)).is_err());
        fs::remove_file(&shared).unwrap();
        let standalone=root.join("lib/node_modules/npm/bin/npm-cli.js");
        fs::create_dir_all(standalone.parent().unwrap()).unwrap();
        fs::write(&standalone,b"npm").unwrap();
        assert_eq!(resolve_npm_cli(&root,None).unwrap(),standalone);
        fs::remove_file(&standalone).unwrap();
        symlink(&external,&standalone).unwrap();
        assert!(resolve_npm_cli(&root,None).is_err());
    }
    #[cfg(target_os="macos")]
    #[test]fn brew_version_and_archive_checksum_are_exact(){
        assert_eq!(homebrew_version(Path::new("/opt/homebrew/Cellar/node/25.6.1_2")),Some("25.6.1"));
        assert_eq!(homebrew_version(Path::new("/usr/local/Cellar/node@22/22.15.0")),Some("22.15.0"));
        for path in ["/tmp/Cellar/node/25.6.1","/opt/homebrew/Cellar/node/25.6.1_bad","/opt/homebrew/Cellar/node/25.6.1-extra"]{
            assert!(homebrew_version(Path::new(path)).is_none());
        }
        let hash="a".repeat(64);
        let name="node-v25.6.1-darwin-arm64.tar.gz";
        let line=format!("{hash}  {name}");
        assert_eq!(checksum_for(&line,name).unwrap(),hash);
        assert!(checksum_for(&line,"another.tar.gz").is_err());
        assert!(checksum_for(&format!("{line}\n{line}"),name).is_err());
        assert!(checksum_for(&format!("bad {name}"),name).is_err());
    }
    #[test]fn lock_rejects_external_dependencies_and_wrong_versions(){
        let key=format!("node_modules/{PACKAGE}");
        let mut lock=json!({"packages":{"":{},(key):{"version":"1.2.3","resolved":"https://registry.npmjs.org/pi/-/pi-1.2.3.tgz","integrity":"sha512-test"}}});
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
