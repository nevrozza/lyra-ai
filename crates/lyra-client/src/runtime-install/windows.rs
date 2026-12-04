//! Windows-specific provisioning primitives; common npm verification and publication stay in the parent.
use super::{invalid as error, Command};
use std::{env,fs,io,os::windows::fs::MetadataExt,path::{Component,Path,PathBuf,Prefix},process::Stdio,time::Duration};
const CREATE_NO_WINDOW:u32=0x08000000;

fn plain(path: &Path, directory: bool) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_attributes() & 0x400 != 0
        || if directory { !meta.is_dir() } else { !meta.is_file() } {
        return Err(error("Unexpected reparse point or file type in managed runtime"));
    }
    Ok(())
}

fn system() -> io::Result<PathBuf> {
    let root = env::var_os("SystemRoot").map(PathBuf::from)
        .ok_or_else(|| error("Missing Windows SystemRoot"))?;
    if !root.is_absolute() { return Err(error("Invalid Windows SystemRoot")); }
    Ok(root)
}

// Rust canonicalize on Windows returns extended-length paths. npm's
// dependency resolver can recurse indefinitely on such prefixes.
// Convert only a canonical local drive path at the npm process boundary.
// Require round-trip identity; never reinterpret an actual UNC/device path.
fn npm_path(path: &Path) -> io::Result<PathBuf> {
    let canonical = path.canonicalize()?;
    let mut components = canonical.components();
    let drive = match components.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::VerbatimDisk(drive) | Prefix::Disk(drive) => drive,
            _ => return Err(error("npm runtime requires a local Windows drive")),
        },
        _ => return Err(error("npm runtime requires an absolute Windows path")),
    };
    if !matches!(components.next(), Some(Component::RootDir)) {
        return Err(error("Invalid canonical npm runtime path"));
    }
    let mut normal = PathBuf::from(format!("{}:\\", char::from(drive)));
    for component in components {
        match component {
            Component::Normal(part) => normal.push(part),
            _ => return Err(error("Invalid canonical npm runtime component")),
        }
    }
    if normal.canonicalize()? != canonical {
        return Err(error("Ordinary npm path does not resolve to the validated location"));
    }
    Ok(normal)
}

fn clean_command(executable: &Path, system: &Path, home: &Path) -> Command {
    let mut command = Command::new(executable);
    command.env_clear()
        .env("SystemRoot", system).env("WINDIR", system)
        .env("HOME", home).env("USERPROFILE", home)
        .env("APPDATA", home).env("LOCALAPPDATA", home)
        .env("TEMP", home).env("TMP", home)
        .env("PATH", system.join("System32"))
        .stdin(Stdio::null()).kill_on_drop(true).creation_flags(CREATE_NO_WINDOW);
    command
}

pub(super) fn check_tree(root: &Path) -> io::Result<()> {
    let mut pending = vec![root.to_path_buf()];
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let mut count = 0usize;
    let mut total_bytes = 0u64;
    while let Some(dir) = pending.pop() {
        plain(&dir, true)?;
        for item in fs::read_dir(dir)? {
            let item = item?;
            count += 1;
            if count > 250_000 { return Err(error("Runtime contains too many entries")); }
            let metadata = fs::symlink_metadata(item.path())?;
            if metadata.file_attributes() & 0x400 != 0 || (!metadata.is_file() && !metadata.is_dir()) {
                return Err(error("Managed runtime contains a reparse point or special file"));
            }
            if metadata.is_dir() { pending.push(item.path()); }
            else {
                total_bytes = total_bytes.saturating_add(metadata.len());
                if total_bytes > 4 * 1024 * 1024 * 1024 {
                    return Err(error("Managed runtime exceeds 4 GiB"));
                }
                // Recursive ACL changes must never touch a file sharing
                // an inode with another location outside this runtime.
                let file = fs::File::open(item.path())?;
                let mut info = BY_HANDLE_FILE_INFORMATION::default();
                if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                if info.nNumberOfLinks != 1 || info.dwFileAttributes & 0x400 != 0 {
                    return Err(error("Managed runtime contains a hardlinked or redirected file"));
                }
            }
        }
    }
    Ok(())
}

pub(super) fn check_regular(path:&Path)->io::Result<()> {
    plain(path,false)?;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION,GetFileInformationByHandle};
    let file=fs::File::open(path)?;
    let mut info=BY_HANDLE_FILE_INFORMATION::default();
    if unsafe{GetFileInformationByHandle(file.as_raw_handle(),&mut info)}==0{return Err(io::Error::last_os_error())}
    if info.nNumberOfLinks!=1||info.dwFileAttributes&0x400!=0{return Err(error("Unexpected link in Pi runtime"))}
    Ok(())
}

pub(crate) fn validate_source(node_root:&Path)->io::Result<(PathBuf,PathBuf,PathBuf)>{
    if !node_root.is_absolute(){return Err(error("Use an absolute trusted Node distribution root"))}
    let root=node_root.canonicalize()?;
    plain(&root,true)?;
    let node=root.join("node.exe");
    let npm=root.join("node_modules/npm/bin/npm-cli.js");
    plain(&node,false)?;
    plain(&npm,false)?;
    let node=node.canonicalize()?;
    let npm=npm.canonicalize()?;
    if !node.starts_with(&root)||!npm.starts_with(&root){return Err(error("Node/npm must be contained in the trusted distribution root"))}
    // npm only supports ordinary local-drive paths reliably. Validate before
    // accepting the owner's choice, including the portable installation path.
    npm_path(&node)?;
    npm_path(&npm)?;
    Ok((root,node,npm))
}

pub(crate) fn candidates()->Vec<PathBuf>{
    let mut roots=Vec::new();
    if let Some(program_files)=env::var_os("ProgramFiles"){roots.push(PathBuf::from(program_files).join("nodejs"));}
    if let Some(path)=env::var_os("PATH"){roots.extend(env::split_paths(&path).filter(|p|p.is_absolute()).take(64));}
    let mut result=Vec::new();
    for root in roots{
        if let Ok((root,_,_))=validate_source(&root){if !result.contains(&root){result.push(root);}}
    }
    result
}

pub(super) fn private_base(data:&Path)->io::Result<PathBuf>{
    let base=super::super::client_runtime::directory(data)?;
    match fs::create_dir(&base){Ok(())=>{},Err(e) if e.kind()==io::ErrorKind::AlreadyExists=>{},Err(e)=>return Err(e)}
    plain(&base,true)?;
    let base=base.canonicalize()?;
    if base.parent()!=data.parent(){return Err(error("Pi runtime directory was redirected"))}
    npm_path(&base)?;
    Ok(base)
}

pub(super) fn npm_command(node:&Path,npm:&Path,scratch:&Path,stage:&Path)->io::Result<Command>{
    let node=npm_path(node)?;
    let npm=npm_path(npm)?;
    let scratch=npm_path(scratch)?;
    let stage=npm_path(stage)?;
    let system=npm_path(&system()?)?;
    let mut command=clean_command(&node,&system,&scratch);
    command.current_dir(&stage).arg(npm)
        .arg("--userconfig").arg(scratch.join("user.npmrc"))
        .arg("--globalconfig").arg(scratch.join("global.npmrc"))
        .arg("--cache").arg(scratch.join("cache"))
        .arg("--prefix").arg(&stage);
    super::npm_flags(&mut command);
    Ok(command)
}

pub(super) async fn prepare_runtime(stage:&Path,scratch:&Path,log:&fs::File,log_path:&Path)->io::Result<()>{
    // Match the existing protected Windows runtime contract. Only the new
    // immutable generation gets AppContainer RX, never Client data or projects.
    let system=system()?;
    let mut acl=clean_command(&system.join("System32/icacls.exe"),&system,scratch);
    acl.current_dir(stage).arg(stage).args(["/grant:r","*S-1-15-2-1:(OI)(CI)RX","/T","/Q"]);
    super::run(&mut acl,log,log_path,Duration::from_secs(180),"Grant runtime AppContainer read/execute").await
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn npm_path_preserves_identity_without_extended_prefix(){
        let dir=tempfile::tempdir().unwrap();
        let normal=npm_path(dir.path()).unwrap();
        assert!(matches!(normal.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_))));
        assert_eq!(normal.canonicalize().unwrap(),dir.path().canonicalize().unwrap());
    }

    #[test]
    fn runtime_scan_rejects_hardlinks_before_acl_changes(){
        let dir=tempfile::tempdir().unwrap();
        let root=dir.path().join("runtime");
        fs::create_dir(&root).unwrap();
        let outside=dir.path().join("private");
        fs::write(&outside,"private").unwrap();
        let linked=root.join("linked");
        fs::hard_link(&outside,&linked).unwrap();
        assert!(check_tree(&root).is_err());
        assert!(check_regular(&linked).is_err());
        fs::remove_file(linked).unwrap();
        fs::write(root.join("ordinary"),"runtime").unwrap();
        check_tree(&root).unwrap();
    }
}
