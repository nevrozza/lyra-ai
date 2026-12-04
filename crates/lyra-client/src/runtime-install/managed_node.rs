//! One immutable Node distribution per release, shared by Pi generations.
use super::{invalid,version_ok,validate_source,check_tree,run,Command};
use sha2::{Digest,Sha256};
use serde_json::Value;
use std::{fs,io::{self,Read},path::{Path,PathBuf},time::Duration};
#[cfg(unix)] use std::process::Stdio;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt,MetadataExt};

const HOST:&str="https://nodejs.org/dist";
const ARCHIVE_LIMIT:u64=256*1024*1024;
fn version_tuple(v:&str)->Option<(u32,u32,u32)>{
    if !version_ok(v){return None}
    let mut p=v.split('.');
    Some((p.next()?.parse().ok()?,p.next()?.parse().ok()?,p.next()?.parse().ok()?))
}
fn latest_lts(index:&Value,platform:&str)->io::Result<String>{
    index.as_array().ok_or_else(||invalid("Invalid official Node release index"))?.iter()
        .filter(|r|r["lts"].as_str().is_some_and(|s|!s.is_empty())&&r["files"].as_array().is_some_and(|files|files.iter().any(|f|f.as_str()==Some(platform))))
        .filter_map(|r|{let v=r["version"].as_str()?.strip_prefix('v')?;let key=version_tuple(v)?;(key>=(22,19,0)).then_some((key,v))})
        .max_by_key(|(key,_)|*key).map(|(_,v)|v.to_owned())
        .ok_or_else(||invalid("No compatible official Node LTS release for this platform"))
}
fn platform()->io::Result<(&'static str,&'static str,&'static str)>{
    match (std::env::consts::OS,std::env::consts::ARCH){
        ("macos","aarch64")=>Ok(("darwin-arm64","osx-arm64-tar","tar.gz")),
        ("macos","x86_64")=>Ok(("darwin-x64","osx-x64-tar","tar.gz")),
        ("windows","x86_64")=>Ok(("win-x64","win-x64-zip","zip")),
        ("windows","aarch64")=>Ok(("win-arm64","win-arm64-zip","zip")),
        ("linux","x86_64")=>Ok(("linux-x64","linux-x64","tar.gz")),
        ("linux","aarch64")=>Ok(("linux-arm64","linux-arm64","tar.gz")),
        _=>Err(invalid("Managed Node LTS is unavailable on this platform")),
    }
}
fn download(url:&str,dest:&Path,limit:u64)->io::Result<String>{
    // Exact official HTTPS URLs only. No redirects, project configuration or shell.
    let response=ureq::AgentBuilder::new().redirects(0).timeout(Duration::from_secs(300)).build()
        .get(url).call().map_err(|e|invalid(format!("Official Node download failed: {e}")))?;
    let mut input=response.into_reader().take(limit+1);
    let mut output=fs::OpenOptions::new().write(true).create_new(true).open(dest)?;
    let mut digest=Sha256::new();
    let mut buffer=[0u8;65536];
    let mut total=0u64;
    use std::io::Write;
    loop{let n=input.read(&mut buffer)?;if n==0{break}total+=n as u64;if total>limit{return Err(invalid("Official Node download exceeds size limit"))}digest.update(&buffer[..n]);output.write_all(&buffer[..n])?;}
    output.sync_all()?;
    Ok(format!("{:x}",digest.finalize()))
}
fn checksum(manifest:&str,filename:&str)->io::Result<String>{
    let mut matches=manifest.lines().filter_map(|line|{
        let mut f=line.split_whitespace();let hash=f.next()?;let name=f.next()?;
        (name==filename&&f.next().is_none()).then_some(hash)
    });
    let hash=matches.next().filter(|h|h.len()==64&&h.bytes().all(|b|b.is_ascii_hexdigit())).ok_or_else(||invalid("Missing official Node archive checksum"))?;
    if matches.next().is_some(){return Err(invalid("Duplicate official Node archive checksum"))}
    Ok(hash.to_ascii_lowercase())
}
fn private_dir(path:&Path)->io::Result<()>{
    let mut builder=fs::DirBuilder::new();
    #[cfg(unix)] builder.mode(0o700);
    match builder.create(path){Ok(())=>{},Err(e) if e.kind()==io::ErrorKind::AlreadyExists=>{},Err(e)=>return Err(e)}
    let m=fs::symlink_metadata(path)?;
    if !m.is_dir()||m.file_type().is_symlink()||path.canonicalize()?!=path{return Err(invalid("Managed Node directory redirected"))}
    #[cfg(unix)] if m.uid()!=unsafe{libc::geteuid()}||m.mode()&0o077!=0{return Err(invalid("Managed Node directory must be owner-private"))}
    #[cfg(windows)] {use std::os::windows::fs::MetadataExt;if m.file_attributes()&0x400!=0{return Err(invalid("Managed Node directory is a reparse point"))}}
    Ok(())
}
fn extract_command(scratch:&Path)->io::Result<Command>{
    #[cfg(windows)]
    {super::windows::archive_command(scratch)}
    #[cfg(unix)]
    {let mut command=Command::new("/usr/bin/tar");command.env_clear().env("PATH","/usr/bin:/bin").env("HOME",scratch).stdin(Stdio::null()).kill_on_drop(true);Ok(command)}
}
pub(super) async fn ensure(base:&Path,scratch:&Path,log:&fs::File,log_path:&Path,progress:&impl Fn(&'static str))->io::Result<(String,PathBuf,PathBuf)>{
    let (target,index_target,extension)=platform()?;
    progress("checking_node");
    let index=scratch.join("node-index.json");
    download(&format!("{HOST}/index.json"),&index,8*1024*1024)?;
    let version=latest_lts(&serde_json::from_slice(&fs::read(index)?)?,index_target)?;
    let managed=base.join("node");
    private_dir(&managed)?;
    let destination=managed.join(&version);
    match fs::symlink_metadata(&destination){
        Ok(m)=>{
            if !m.is_dir()||m.file_type().is_symlink()||destination.canonicalize()?!=destination{return Err(invalid("Managed Node release redirected"))}
            check_tree(&destination)?;
            let (_,node,npm)=validate_source(&destination)?;
            return Ok((version,node,npm))
        }
        Err(e) if e.kind()==io::ErrorKind::NotFound=>{},
        Err(e)=>return Err(e),
    }
    progress("downloading_node");
    let name=format!("node-v{version}-{target}");
    let filename=format!("{name}.{extension}");
    let manifest=scratch.join("SHASUMS256.txt");
    let archive=scratch.join(&filename);
    download(&format!("{HOST}/v{version}/SHASUMS256.txt"),&manifest,256*1024)?;
    let expected=checksum(&fs::read_to_string(manifest)?,&filename)?;
    if download(&format!("{HOST}/v{version}/{filename}"),&archive,ARCHIVE_LIMIT)?!=expected{return Err(invalid("Official Node archive SHA-256 mismatch"))}
    // Extract only Node and npm, not the distribution's wrapper symlinks,
    // headers, docs or unrelated commands. Stage under the reserved runtime
    // volume so publication is an atomic rename.
    let stage=tempfile::Builder::new().prefix("node-install-").tempdir_in(&managed)?;
    let stage_path=stage.path().canonicalize()?;
    let (binary,npm)=if cfg!(windows){("node.exe","node_modules/npm")}else{("bin/node","lib/node_modules/npm")};
    let mut command=extract_command(scratch)?;
    #[cfg(windows)]
    let (archive,extract_path)=(super::windows::npm_path(&archive)?,super::windows::npm_path(&stage_path)?);
    #[cfg(unix)]
    let extract_path=&stage_path;
    command.arg("-xf").arg(&archive).arg("-C").arg(&extract_path)
        .arg(format!("{name}/{binary}")).arg(format!("{name}/{npm}"));
    run(&mut command,log,log_path,Duration::from_secs(180),"Extract verified official Node").await?;
    let root=stage_path.join(&name);
    if root.canonicalize()?!=root{return Err(invalid("Extracted Node release redirected"))}
    check_tree(&root)?;
    validate_source(&root)?;
    #[cfg(windows)] super::windows::prepare_runtime(&root,scratch,log,log_path).await?;
    if destination.exists(){return Err(invalid("Managed Node release already exists"))}
    fs::rename(&root,&destination)?;
    let (_,node,npm)=validate_source(&destination)?;
    Ok((version,node,npm))
}

#[cfg(test)]
mod tests{
    use super::*;
    use serde_json::json;
    #[test]fn latest_lts_is_numeric_compatible_and_platform_specific(){
        let index=json!([
            {"version":"v99.0.0","lts":false,"files":["linux-x64"]},
            {"version":"v98.0.0","lts":"X","files":["win-x64-zip"]},
            {"version":"v24.9.0","lts":"X","files":["linux-x64"]},
            {"version":"v24.10.0","lts":"X","files":["linux-x64"]},
            {"version":"v22.18.0","lts":"X","files":["linux-x64"]}
        ]);
        assert_eq!(latest_lts(&index,"linux-x64").unwrap(),"24.10.0");
        assert!(latest_lts(&index,"linux-arm64").is_err());
    }
    #[test]fn checksum_requires_exact_unique_archive(){
        let hash="a".repeat(64);let name="node.tar.gz";let line=format!("{hash}  {name}");
        assert_eq!(checksum(&line,name).unwrap(),hash);
        assert!(checksum(&line,"another").is_err());
        assert!(checksum(&format!("{line}\n{line}"),name).is_err());
    }
}
