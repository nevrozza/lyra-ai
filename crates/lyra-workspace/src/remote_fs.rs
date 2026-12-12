//! Remote-only filesystem boundary. The ordinary local file tools keep their
//! existing semantics. Refuse aliases, linked regular files and nested mounts;
//! Unix reads, mutations and listing walk anchored directory descriptors.
use std::{fs, io::{self, Read}, path::{Path, PathBuf}};

#[cfg(unix)]
#[path = "remote-fs/unix.rs"]
mod unix;

fn denied(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message.into())
}
/// Verify the exact bytes that are written, not just the previously
/// inspected source. A failed copy must never publish its temporary file.
fn copy_binary_verified(mut source:impl Read,mut destination:impl io::Write,size:u64,digest:&str,check_access:&impl Fn()->io::Result<()>)->io::Result<()>{
    let mut buffer=vec![0u8;256*1024];
    let mut remaining=size;
    let mut hash=ring::digest::Context::new(&ring::digest::SHA256);
    while remaining>0{
        check_access()?;
        let n=remaining.min(buffer.len() as u64) as usize;
        source.read_exact(&mut buffer[..n])?;
        destination.write_all(&buffer[..n])?;
        hash.update(&buffer[..n]);
        remaining-=n as u64;
    }
    if source.read(&mut buffer[..1])?!=0{return Err(denied("Binary export source exceeds declared length"));}
    let actual=hash.finish().as_ref().iter().map(|b|format!("{b:02x}")).collect::<Vec<_>>().join("");
    if actual!=digest{return Err(denied("Binary export source digest mismatch"));}
    check_access()
}

pub struct Root {
    path: PathBuf,
    handle: fs::File,
}

impl Root {
    /// The canonical path captured with this pinned directory handle.
    pub fn path(&self) -> &Path { &self.path }

    pub fn capture(path: &Path) -> io::Result<Self> {
        if path.canonicalize()?.as_path() != path {
            return Err(denied("Remote workspace root changed"));
        }
        let handle = open_directory(path)?;
        if !handle.metadata()?.is_dir() { return Err(denied("Expected remote workspace directory")); }
        let root = Self { path:path.to_path_buf(), handle };
        root.check()?;
        Ok(root)
    }

    /// Persist the OS directory identity, not mutable modification times.
    /// The live descriptor is also retained across reconnects.
    pub fn identity(&self) -> io::Result<String> {
        self.check()?;
        let meta = self.handle.metadata()?;
        let birth = meta.created().ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|time| format!("{}:{}", time.as_secs(), time.subsec_nanos())).unwrap_or_default();
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Ok(format!("unix:{}:{}:{birth}", meta.dev(), meta.ino()))
        }
        #[cfg(windows)]
        {
            let info = windows_info(&self.handle)?;
            Ok(format!("windows:{}:{}:{}:{birth}", info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow))
        }
        #[cfg(not(any(unix, windows)))]
        Err(denied("Remote filesystem identity unavailable"))
    }

    pub fn duplicate(&self, path: &Path) -> io::Result<Self> {
        if self.path != path { return Err(denied("Pinned workspace path changed")); }
        self.check()?;
        Ok(Self { path: self.path.clone(), handle: self.handle.try_clone()? })
    }

    pub fn check(&self) -> io::Result<()> {
        if self.path.canonicalize()?.as_path() != self.path.as_path() {
            return Err(denied("Remote workspace root changed"));
        }
        let current = open_directory(&self.path)?;
        if !same_identity(&self.handle, &current)? {
            return Err(denied("Remote workspace directory was replaced"));
        }
        Ok(())
    }

    /// Create exactly one new child in a locally authorized parent. Never
    /// turn an existing directory into an implicitly authorized project.
    pub fn create_child_exclusive(&self, child: &Path) -> io::Result<Self> {
        let mut components = child.components();
        if !matches!(components.next(), Some(std::path::Component::Normal(_))) || components.next().is_some() {
            return Err(denied("Expected one new directory name"));
        }
        self.check()?;
        let target = self.resolve(child, true)?;
        #[cfg(unix)]
        let created = self.mkdir_exclusive(child)?;
        #[cfg(not(unix))]
        let created = {
            fs::create_dir(&target)?;
            Self::capture(&target)?
        };
        self.check()?;
        if created.path != target { return Err(denied("Created directory path changed")); }
        created.check()?;
        Ok(created)
    }

    /// Check existing components, including the final file. Missing suffixes
    /// are permitted only for the existing guarded creation path. This is a
    /// preflight, not a race-free mutation API against arbitrary local writers.
    pub fn resolve(&self, relative: &Path, directory: bool) -> io::Result<PathBuf> {
        self.check()?;
        let target = crate::write_scope::resolve(&self.path, relative, directory)?;
        let relative = target.strip_prefix(&self.path).map_err(|_| denied("Remote path escaped workspace"))?;
        let mut path = self.path.clone();
        let root_metadata = self.handle.metadata()?;
        for component in relative.components() {
            path.push(component);
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(error) if error.kind() == io::ErrorKind::NotFound => break,
                Err(error) => return Err(error),
            };
            check_metadata(&meta, &root_metadata)?;
            #[cfg(windows)]
            if meta.is_file() {
                let file = open_file(&path)?;
                check_handle(&file, &self.handle)?;
            }
        }
        #[cfg(target_os = "linux")]
        crate::sandbox::reject_nested_mounts(&self.path, &target)?;
        Ok(target)
    }

    /// A native command reads the mounted project directly, not through
    /// individual guarded file RPCs. Refuse existing hardlinks, special
    /// files and mount crossings before granting that broader read view.
    /// Symlinks are not followed: the OS sandbox checks their resolved
    /// targets against its workspace/toolchain policy.
    ///
    /// Bounded preflight, not an atomic snapshot against local editors.
    #[cfg(unix)]
    pub fn check_native_tree(&self, cancelled: &impl Fn() -> bool) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        const MAX_ENTRIES: usize = 100_000;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        let check_budget = || -> io::Result<()> {
            if cancelled() { return Err(denied("NODE_CANCELLED: native tree inspection stopped")); }
            if std::time::Instant::now() >= deadline {
                return Err(denied("Native workspace inspection exceeded its time budget"));
            }
            Ok(())
        };
        check_budget()?;
        self.check()?;
        #[cfg(target_os = "linux")]
        crate::sandbox::reject_nested_mounts(&self.path, &self.path)?;
        let device = self.handle.metadata()?.dev();
        let mut pending = vec![self.path.clone()];
        let mut count = 0usize;
        while let Some(dir) = pending.pop() {
            check_budget()?;
            // Walk only directories still reachable from the pinned root.
            let handle = self.open_relative(&dir, true)?;
            check_handle(&handle, &self.handle)?;
            let meta = fs::symlink_metadata(&dir)?;
            if !meta.is_dir() || meta.dev() != device
                || meta.ino() != handle.metadata()?.ino() {
                return Err(denied("Native workspace directory changed"));
            }
            for entry in fs::read_dir(&dir)? {
                count += 1;
                if count > MAX_ENTRIES { return Err(denied("Native workspace exceeds inspection budget (100000 entries)")); }
                if count % 128 == 0 { check_budget()?; }
                let entry = entry?;
                let meta = fs::symlink_metadata(entry.path())?;
                if meta.dev() != device { return Err(denied("Native workspace crosses a filesystem")); }
                if meta.file_type().is_symlink() { continue; }
                if meta.is_dir() { pending.push(entry.path()); }
                else if !meta.is_file() || meta.nlink() != 1 {
                    return Err(denied("Native workspace contains a hardlinked or special file"));
                }
            }
        }
        #[cfg(target_os = "linux")]
        crate::sandbox::reject_nested_mounts(&self.path, &self.path)?;
        self.check()?;
        check_budget()
    }

    #[cfg(windows)]
    pub fn check_native_tree(&self, cancelled: &impl Fn() -> bool) -> io::Result<()> {
        // Experimental PSEC owns the filesystem boundary. Do not revive
        // per-file ACL scans or claim that a preflight closes alias races.
        // Keep the existing root identity/revocation checks; native alias
        // confinement is a mandatory real-host validation before release.
        if cancelled() { return Err(denied("NODE_CANCELLED: native root check stopped")); }
        if !crate::mxc::available() { return Err(denied("Experimental native MXC unavailable")); }
        self.check()
    }

    #[cfg(not(any(unix, windows)))]
    pub fn check_native_tree(&self, _: &impl Fn() -> bool) -> io::Result<()> {
        Err(denied("Native remote workspace checks unavailable"))
    }

    #[cfg(windows)]
    pub(crate) fn delete_entry(&self,relative:&Path,directory:bool,expected:Option<&[u8]>,limit:u64,check_access:impl Fn()->io::Result<()>)->io::Result<()>{
        use std::os::windows::{fs::OpenOptionsExt,io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS,FILE_FLAG_OPEN_REPARSE_POINT,FILE_DISPOSITION_INFO,FileDispositionInfo,SetFileInformationByHandle};
        let target=self.resolve(relative,directory)?;
        check_access()?;
        // DELETE plus GENERIC_READ. Delete through the exact validated handle.
        let mut file=fs::OpenOptions::new().access_mode(0x80010000).share_mode(1)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT|if directory{FILE_FLAG_BACKUP_SEMANTICS}else{0})
            .open(&target).map_err(|e|if e.kind()==io::ErrorKind::NotFound{crate::write_scope::reject_edit("DELETE_MISSING","Entry no longer exists; inspect the directory.")}else{e})?;
        check_handle(&file,&self.handle)?;
        if file.metadata()?.is_dir()!=directory{return Err(denied("Remote delete target type changed"))}
        if !directory{
            let mut bytes=Vec::new();
            (&mut file).take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
            if bytes.len() as u64>limit||expected!=Some(bytes.as_slice()){return Err(denied("FILE_CHANGED: file changed before deletion"))}
        }
        check_access()?;
        let current=self.resolve(relative,directory)?;
        let current=if directory{open_directory(&current)?}else{open_file(&current)?};
        if !same_identity(&file,&current)?{return Err(denied("FILE_CHANGED: entry changed before deletion"))}
        drop(current);
        let info=FILE_DISPOSITION_INFO{DeleteFile:true};
        if unsafe{SetFileInformationByHandle(file.as_raw_handle(),FileDispositionInfo,(&info as *const FILE_DISPOSITION_INFO).cast(),std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32)}==0{
            let e=io::Error::last_os_error();
            return Err(if directory&&e.raw_os_error()==Some(145){crate::write_scope::reject_edit("DIRECTORY_NOT_EMPTY","List the directory and remove individual intended entries first.")}else{e})
        }
        drop(file);
        self.check()?;
        check_access()
    }

    #[cfg(not(any(unix,windows)))]
    pub(crate) fn delete_entry(&self,_:&Path,_:bool,_:Option<&[u8]>,_:u64,_:impl Fn()->io::Result<()>)->io::Result<()>{Err(denied("Guarded deletion unavailable on this OS"))}

    /// Owner-directed binary publication, not a model write primitive.
    /// No overwrites; the selected parent must already exist.
    pub fn create_binary(&self,relative:&Path,bytes:&[u8],limit:u64,check_access:impl Fn()->io::Result<()>)->io::Result<()>{
        let digest=ring::digest::digest(&ring::digest::SHA256,bytes).as_ref().iter().map(|b|format!("{b:02x}")).collect::<Vec<_>>().join("");
        self.create_binary_stream(relative,bytes,bytes.len() as u64,&digest,limit,check_access)
    }
    /// Stream a verified immutable artifact into an existing, guarded
    /// directory. Publication is atomic no-clobber on supported platforms.
    pub fn create_binary_stream(&self,relative:&Path,source:impl Read,size:u64,digest:&str,limit:u64,check_access:impl Fn()->io::Result<()>)->io::Result<()>{
        if size==0||size>limit||digest.len()!=64||!digest.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b)){
            return Err(denied("Invalid binary export size or digest"));
        }
        let target=self.resolve(relative,false)?;
        let parent=target.parent().ok_or_else(||denied("Missing export parent"))?;
        if !parent.is_dir(){return Err(denied("Choose an existing destination directory"));}
        check_access()?;
        #[cfg(unix)]
        {
            // Existing descriptor-based no-clobber publication.
            self.replace_with(relative,None,limit,true,&check_access,|file|copy_binary_verified(source,file,size,digest,&check_access))?;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS,FILE_FLAG_OPEN_REPARSE_POINT};
            // Pin root and each directory through publication, withholding
            // FILE_SHARE_DELETE so cooperating and ordinary rename/delete
            // operations cannot swap the selected directory chain.
            let mut pins=Vec::new();
            let pin=|path:&Path|->io::Result<fs::File>{
                let handle=fs::OpenOptions::new().read(true).share_mode(3)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS|FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
                check_handle(&handle,&self.handle)?;
                if !handle.metadata()?.is_dir(){return Err(denied("Export parent is not a directory"));}
                Ok(handle)
            };
            let mut path=self.path.clone();
            let root=pin(&path)?;
            if !same_identity(&root,&self.handle)?{return Err(denied("Export root changed"));}
            pins.push(root);
            for part in parent.strip_prefix(&self.path).map_err(|_|denied("Export path escaped root"))?.components(){
                path.push(part);pins.push(pin(&path)?);
            }
            if self.resolve(relative,false)?!=target{return Err(denied("Export path changed"));}
            match fs::symlink_metadata(&target){
                Ok(_)=>return Err(io::Error::new(io::ErrorKind::AlreadyExists,"Export never overwrites an existing file")),
                Err(e) if e.kind()==io::ErrorKind::NotFound=>{},
                Err(e)=>return Err(e),
            }
            let mut temp=tempfile::Builder::new().prefix(".lyra-export-").tempfile_in(parent)?;
            copy_binary_verified(source,temp.as_file_mut(),size,digest,&check_access)?;
            temp.as_file().sync_all()?;
            check_handle(temp.as_file(),&self.handle)?;
            check_access()?;self.check()?;
            if self.resolve(relative,false)?!=target{return Err(denied("Export path changed"));}
            // persist_noclobber publishes without replacing an existing entry.
            temp.persist_noclobber(&target).map_err(|e|e.error)?;
            drop(pins);
        }
        #[cfg(not(any(unix,windows)))]
        return Err(denied("Binary export unavailable on this OS"));
        self.check()?;check_access()
    }

    // Hold each directory against rename/delete/reparse modification while
    // opening a file or enumerating names. The checked handles are live
    // until the operation completes; never enumerate an unchecked path.
    #[cfg(windows)]
    fn pin_read_directories(&self, directory:&Path)->io::Result<Vec<fs::File>>{
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS,FILE_FLAG_OPEN_REPARSE_POINT};
        let relative=directory.strip_prefix(&self.path).map_err(|_|denied("Remote directory escaped root"))?;
        let pin=|path:&Path|->io::Result<fs::File>{
            let handle=fs::OpenOptions::new().read(true).share_mode(1)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS|FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
            check_handle(&handle,&self.handle)?;
            if !handle.metadata()?.is_dir(){return Err(denied("Remote parent is not a directory"))}
            Ok(handle)
        };
        let mut path=self.path.clone();
        let first=pin(&path)?;
        if !same_identity(&first,&self.handle)?{return Err(denied("Remote root changed"))}
        let mut pins=vec![first];
        for part in relative.components(){path.push(part);pins.push(pin(&path)?);}
        self.check()?;
        Ok(pins)
    }

    #[cfg(windows)]
    pub fn list(&self, relative:Option<&Path>)->io::Result<serde_json::Value>{
        let target=match relative{Some(path)=>self.resolve(path,true)?,None=>self.path.clone()};
        let _pins=self.pin_read_directories(&target)?;
        let mut entries=Vec::new();
        let mut truncated=false;
        for entry in fs::read_dir(&target)?{
            let entry=entry?;
            if entries.len()==1000{truncated=true;break}
            let kind=entry.file_type()?;
            entries.push(serde_json::json!({"name":entry.file_name().to_string_lossy(),
                "type":if kind.is_symlink(){"symlink"}else if kind.is_dir(){"directory"}else if kind.is_file(){"file"}else{"other"}}));
        }
        self.check()?;
        Ok(serde_json::json!({"entries":entries,"truncated":truncated}))
    }
    #[cfg(not(any(unix,windows)))]
    pub fn list(&self,_:Option<&Path>)->io::Result<serde_json::Value>{Err(denied("Guarded listing unavailable on this OS"))}

    /// Open a regular file through the same pinned-root checks as read().
    pub fn open_read(&self, relative: &Path) -> io::Result<(PathBuf, fs::File)> {
        let target = self.resolve(relative, false)?;
        #[cfg(unix)]
        let file = self.open_relative(&target, false)?;
        #[cfg(windows)]
        let _pins=self.pin_read_directories(target.parent().ok_or_else(||denied("Missing remote parent"))?)?;
        #[cfg(not(unix))]
        let file = open_file(&target)?;
        check_handle(&file, &self.handle)?;
        if !file.metadata()?.is_file() { return Err(denied("Only regular remote files can be read")); }
        self.check()?;
        Ok((target,file))
    }

    pub fn read(&self, relative: &Path, limit: u64) -> io::Result<(PathBuf, Vec<u8>)> {
        let (target,file)=self.open_read(relative)?;
        let mut bytes = Vec::new();
        file.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit { return Err(denied("Remote file exceeds guarded read limit")); }
        self.check()?;
        Ok((target, bytes))
    }
}




fn open_directory(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT};
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_dir() { return Err(denied("Expected remote directory")); }
    check_metadata(&file.metadata()?, &file.metadata()?)?;
    Ok(file)
}

#[cfg(not(unix))]
fn open_file(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.open(path)
}

fn check_metadata(meta: &fs::Metadata, root: &fs::Metadata) -> io::Result<()> {
    if meta.file_type().is_symlink() || (!meta.is_file() && !meta.is_dir()) {
        return Err(denied("Remote aliases and special files are not allowed"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.dev() != root.dev() || (meta.is_file() && meta.nlink() != 1) {
            return Err(denied("Remote mount crossings and hardlinked files are not allowed"));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 { return Err(denied("Remote reparse points are not allowed")); }
    }
    let _ = root;
    Ok(())
}

#[cfg(target_os = "linux")]
fn mount_id(file: &fs::File) -> io::Result<u64> {
    use std::os::fd::AsRawFd;
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd()))?;
    info.lines().find_map(|line| line.strip_prefix("mnt_id:").and_then(|value| value.trim().parse().ok()))
        .ok_or_else(|| denied("Could not verify Linux descriptor mount identity"))
}

fn check_handle(file: &fs::File, root: &fs::File) -> io::Result<()> {
    check_metadata(&file.metadata()?, &root.metadata()?)?;
    #[cfg(target_os = "linux")]
    if mount_id(file)? != mount_id(root)? { return Err(denied("Remote bind mount crossing refused")); }
    #[cfg(windows)]
    {
        let info = windows_info(file)?;
        if info.dwVolumeSerialNumber != windows_info(root)?.dwVolumeSerialNumber
            || info.dwFileAttributes & 0x400 != 0
            || (file.metadata()?.is_file() && info.nNumberOfLinks != 1) {
            return Err(denied("Remote mount, reparse point or hardlink refused"));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn windows_info(file: &fs::File) -> io::Result<windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

fn same_identity(a: &fs::File, b: &fs::File) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (a_meta, b_meta) = (a.metadata()?, b.metadata()?);
        let same = a_meta.dev() == b_meta.dev() && a_meta.ino() == b_meta.ino();
        #[cfg(target_os = "linux")]
        return Ok(same && mount_id(a)? == mount_id(b)?);
        #[cfg(not(target_os = "linux"))]
        return Ok(same);
    }
    #[cfg(windows)]
    {
        let (a, b) = (windows_info(a)?, windows_info(b)?);
        return Ok(a.dwVolumeSerialNumber == b.dwVolumeSerialNumber && a.nFileIndexHigh == b.nFileIndexHigh && a.nFileIndexLow == b.nFileIndexLow);
    }
    #[cfg(not(any(unix, windows)))]
    { let _ = (a, b); Err(denied("Remote filesystem identity unavailable on this OS")) }
}


#[cfg(test)]
mod exclusive_creation_tests {
    use super::*;

    #[test]
    fn streamed_export_checks_digest_exact_length_and_revocation_before_publication(){
        use std::cell::Cell;
        let temp=tempfile::tempdir().unwrap();
        let directory=temp.path().canonicalize().unwrap();
        let root=Root::capture(&directory).unwrap();
        let bytes=vec![42u8;256*1024+17];
        let size=bytes.len() as u64;
        let hash=ring::digest::digest(&ring::digest::SHA256,&bytes).as_ref().iter().map(|b|format!("{b:02x}")).collect::<Vec<_>>().join("");
        let path=Path::new("out.motion");
        assert!(root.create_binary_stream(path,&bytes[..bytes.len()-1],size,&hash,size,||Ok(())).is_err());
        assert!(root.create_binary_stream(path,bytes.as_slice(),size-1,&hash,size,||Ok(())).is_err());
        assert!(root.create_binary_stream(path,bytes.as_slice(),size,&"0".repeat(64),size,||Ok(())).is_err());
        assert!(!directory.join(path).exists());
        struct RevokingReader<'a>{inner:std::io::Cursor<&'a [u8]>,revoked:&'a Cell<bool>}
        impl Read for RevokingReader<'_>{
            fn read(&mut self,buf:&mut [u8])->io::Result<usize>{let n=self.inner.read(buf)?;self.revoked.set(true);Ok(n)}
        }
        let revoked=Cell::new(false);
        let source=RevokingReader{inner:std::io::Cursor::new(bytes.as_slice()),revoked:&revoked};
        assert!(root.create_binary_stream(path,source,size,&hash,size,||if revoked.get(){Err(denied("revoked"))}else{Ok(())}).is_err());
        assert_eq!(fs::read_dir(&directory).unwrap().count(),0);
        root.create_binary_stream(path,bytes.as_slice(),size,&hash,size,||Ok(())).unwrap();
        assert_eq!(fs::read(directory.join(path)).unwrap(),bytes);
        assert!(root.create_binary_stream(path,bytes.as_slice(),size,&hash,size,||Ok(())).is_err());
        assert_eq!(fs::read_dir(&directory).unwrap().count(),1);
    }
    #[test]
    fn streamed_export_does_not_replace_a_destination_created_mid_copy(){
        let temp=tempfile::tempdir().unwrap();
        let directory=temp.path().canonicalize().unwrap();
        let root=Root::capture(&directory).unwrap();
        let bytes=b"source bytes";
        let hash=ring::digest::digest(&ring::digest::SHA256,bytes).as_ref().iter().map(|b|format!("{b:02x}")).collect::<Vec<_>>().join("");
        struct RacingReader<'a>{inner:std::io::Cursor<&'a [u8]>,target:PathBuf,created:bool}
        impl Read for RacingReader<'_>{
            fn read(&mut self,buf:&mut [u8])->io::Result<usize>{
                if !self.created{fs::write(&self.target,b"other writer")?;self.created=true;}
                self.inner.read(buf)
            }
        }
        let path=Path::new("out.motion");
        let target=directory.join(path);
        let source=RacingReader{inner:std::io::Cursor::new(bytes.as_slice()),target:target.clone(),created:false};
        assert!(root.create_binary_stream(path,source,bytes.len() as u64,&hash,1024,||Ok(())).is_err());
        assert_eq!(fs::read(target).unwrap(),b"other writer");
        assert_eq!(fs::read_dir(&directory).unwrap().count(),1);
    }
    #[test]
    fn binary_export_keeps_original_bytes_and_never_clobbers(){
        let temp=tempfile::tempdir().unwrap();
        let directory=temp.path().canonicalize().unwrap();
        let root=Root::capture(&directory).unwrap();
        fs::create_dir(directory.join("assets")).unwrap();
        let path=Path::new("assets/frame.png");
        let bytes=b"\x89PNG\r\n\x1a\noriginal";
        root.create_binary(path,bytes,1024,||Ok(())).unwrap();
        assert_eq!(root.read(path,1024).unwrap().1,bytes);
        assert!(root.create_binary(path,b"different",1024,||Ok(())).is_err());
        assert_eq!(fs::read(directory.join(path)).unwrap(),bytes);
        assert!(root.create_binary(Path::new("../escape.png"),bytes,1024,||Ok(())).is_err());
        assert!(root.create_binary(Path::new("missing/frame.png"),bytes,1024,||Ok(())).is_err());
        assert!(!directory.join("missing").exists());
        assert!(root.create_binary(Path::new("assets/large.png"),bytes,1,||Ok(())).is_err());
        assert!(root.create_binary(Path::new("assets/revoked.png"),bytes,1024,||Err(denied("revoked"))).is_err());
        assert!(!directory.join("assets/revoked.png").exists());
        #[cfg(unix)]
        {
            let outside=tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(outside.path(),directory.join("alias")).unwrap();
            assert!(root.create_binary(Path::new("alias/escape.png"),bytes,1024,||Ok(())).is_err());
            assert!(!outside.path().join("escape.png").exists());
        }
    }

    #[test]
    fn new_child_is_exclusive_and_cannot_escape_parent() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().canonicalize().unwrap();
        let parent = Root::capture(&directory).unwrap();
        let child = parent.create_child_exclusive(Path::new("new-project")).unwrap();
        child.check().unwrap();
        assert_eq!(child.path, directory.join("new-project"));
        assert_eq!(fs::read_dir(&child.path).unwrap().count(), 0);
        fs::write(child.path.join("keep.txt"), "keep").unwrap();
        assert!(parent.create_child_exclusive(Path::new("new-project")).is_err());
        assert_eq!(fs::read_to_string(child.path.join("keep.txt")).unwrap(), "keep");
        assert!(parent.create_child_exclusive(Path::new("../escape")).is_err());
        assert!(parent.create_child_exclusive(Path::new("two/levels")).is_err());
    }
}
