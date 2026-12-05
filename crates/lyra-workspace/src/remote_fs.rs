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

pub struct Root {
    path: PathBuf,
    handle: fs::File,
}

impl Root {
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

    // Candidate Windows native preflight, deliberately test-only until
    // grant/revocation and runtime integration are ready. Unlike Unix,
    // reject all reparse points (including directory junctions).
    // This is a bounded preflight, NOT an atomic snapshot against host
    // writers or permission to apply recursive ACLs to a live project.
    #[cfg(all(windows,test))]
    pub(crate) fn inspect_windows_native_tree(&self,cancelled:&impl Fn()->bool)->io::Result<()>{
        const MAX_ENTRIES:usize=100_000;
        let deadline=std::time::Instant::now()+std::time::Duration::from_secs(15);
        let budget=||->io::Result<()>{
            if cancelled(){return Err(denied("NODE_CANCELLED: Windows native inspection stopped"))}
            if std::time::Instant::now()>=deadline{return Err(denied("Windows native inspection exceeded time budget"))}
            Ok(())
        };
        budget()?;
        self.check()?;
        let root_meta=self.handle.metadata()?;
        let mut pending=vec![self.path.clone()];
        let mut count=0usize;
        while let Some(dir)=pending.pop(){
            budget()?;
            self.check()?;
            let relative=dir.strip_prefix(&self.path).map_err(|_|denied("Windows inspection escaped root"))?;
            // Validate every existing component. The root itself is pinned.
            if !relative.as_os_str().is_empty(){self.resolve(relative,true)?;}
            let handle=open_directory(&dir)?;
            check_handle(&handle,&self.handle)?;
            for item in fs::read_dir(&dir)?{
                count+=1;
                if count>MAX_ENTRIES{return Err(denied("Windows native inspection exceeds 100000 entries"))}
                if count%128==0{budget()?;}
                let path=item?.path();
                let meta=fs::symlink_metadata(&path)?;
                check_metadata(&meta,&root_meta)?;
                let relative=path.strip_prefix(&self.path).map_err(|_|denied("Windows inspection escaped root"))?;
                self.resolve(relative,meta.is_dir())?;
                if meta.is_dir(){
                    let child=open_directory(&path)?;
                    check_handle(&child,&self.handle)?;
                    pending.push(path);
                }else{
                    let child=open_file(&path)?;
                    check_handle(&child,&self.handle)?;
                }
            }
        }
        self.check()?;
        budget()
    }

    #[cfg(not(unix))]
    pub fn check_native_tree(&self, _: &impl Fn() -> bool) -> io::Result<()> {
        Err(denied("Native remote workspace checks require the Unix sandbox"))
    }

    // Test-only bounded content snapshot for disposable workspace copies.
    // The host never copies source ACLs, alternate streams, reparse points,
    // hardlinks or executable metadata. This is not an atomic snapshot
    // against concurrent local changes: production needs a stronger fence.
    #[cfg(all(windows,test))]
    pub(crate) fn stage_snapshot_fixture(&self)->io::Result<Vec<(PathBuf,Option<Vec<u8>>)>>{
        const MAX_OBJECTS:usize=256;
        const MAX_BYTES:usize=4*1024*1024;
        let deadline=std::time::Instant::now()+std::time::Duration::from_secs(15);
        let mut pending=vec![PathBuf::new()];
        let mut entries=Vec::new();
        let mut total=0usize;
        self.check()?;
        while let Some(relative)=pending.pop(){
            if std::time::Instant::now()>=deadline{return Err(denied("Staging inspection deadline exceeded"))}
            let directory=if relative.as_os_str().is_empty(){self.path.clone()}else{self.resolve(&relative,true)?};
            let handle=open_directory(&directory)?;
            check_handle(&handle,&self.handle)?;
            if windows_final_path(&handle)?!=directory{return Err(denied("Staging directory changed"))}
            for item in fs::read_dir(&directory)?{
                if entries.len()>=MAX_OBJECTS||std::time::Instant::now()>=deadline{
                    return Err(denied("Staging object or time budget exceeded"))
                }
                let item=item?;
                let child=relative.join(item.file_name());
                let meta=fs::symlink_metadata(item.path())?;
                check_metadata(&meta,&self.handle.metadata()?)?;
                if meta.is_dir(){
                    self.resolve(&child,true)?;
                    pending.push(child.clone());
                    entries.push((child,None));
                }else{
                    let (_,bytes)=self.read(&child,(MAX_BYTES-total) as u64)?;
                    total=total.checked_add(bytes.len()).ok_or_else(||denied("Staging size overflow"))?;
                    if total>MAX_BYTES{return Err(denied("Staging byte budget exceeded"))}
                    entries.push((child,Some(bytes)));
                }
            }
        }
        self.check()?;
        entries.sort_by(|a,b|a.0.cmp(&b.0));
        Ok(entries)
    }

    // Test-only broker primitive. Open an EXISTING regular file in a
    // selected root, without changing its ACL or integrity label. Retain
    // non-share-delete ancestor handles and exclude other writers/deleters
    // while the capability is live. This is not a general shell mount.
    #[cfg(all(windows,test))]
    pub(crate) fn pin_existing_write_fixture(&self,relative:&Path)->io::Result<WindowsWriteFixture>{
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS,FILE_FLAG_OPEN_REPARSE_POINT};
        self.check()?;
        let target=self.resolve(relative,false)?;
        let parent=target.parent().ok_or_else(||denied("Missing write capability parent"))?;
        let parent=parent.strip_prefix(&self.path).map_err(|_|denied("Write capability outside root"))?;
        let mut path=self.path.clone();
        let mut directories=Vec::new();
        let pin_dir=|path:&Path|->io::Result<fs::File>{
            let handle=fs::OpenOptions::new().read(true).share_mode(3)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS|FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
            check_handle(&handle,&self.handle)?;
            if !handle.metadata()?.is_dir()||windows_final_path(&handle)?!=path{
                return Err(denied("Write capability directory changed"))
            }
            Ok(handle)
        };
        let root=pin_dir(&path)?;
        if !same_identity(&root,&self.handle)?{return Err(denied("Write capability root changed"))}
        directories.push(root);
        for component in parent.components(){
            path.push(component);
            directories.push(pin_dir(&path)?);
        }
        // OPEN_EXISTING only. No truncate/create, no pathname-based mutation.
        let file=fs::OpenOptions::new().read(true).write(true).share_mode(1)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(&target)?;
        check_handle(&file,&self.handle)?;
        if !file.metadata()?.is_file()||windows_final_path(&file)?!=target{
            return Err(denied("Write capability target changed"))
        }
        self.check()?;
        if self.resolve(relative,false)?!=target{return Err(denied("Write capability path changed"))}
        Ok(WindowsWriteFixture{file,_directories:directories})
    }

    // Test-only exclusive creation under an existing, pinned parent.
    // No overwrite, recursive mkdir, ACL modification or host fallback
    // for an arbitrary command. Path-based creation is not a general
    // race-proof NT namespace API; the caller owns the disposable fixture.
    #[cfg(all(windows,test))]
    pub(crate) fn create_stage_entry_fixture(&self,relative:&Path,data:Option<&[u8]>,
        check_access:impl Fn()->io::Result<()>)->io::Result<()>{
        use std::{io::Write,os::windows::fs::OpenOptionsExt,path::Component};
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS,FILE_FLAG_OPEN_REPARSE_POINT};
        if relative.as_os_str().is_empty()||!relative.components().all(|c|matches!(c,Component::Normal(_))){
            return Err(denied("Invalid stage creation path"))
        }
        let target=self.resolve(relative,data.is_none())?;
        let parent=target.parent().ok_or_else(||denied("Missing creation parent"))?;
        let parent_relative=parent.strip_prefix(&self.path).map_err(|_|denied("Creation parent outside root"))?;
        let mut path=self.path.clone();
        let mut pinned=Vec::new();
        let pin_dir=|path:&Path|->io::Result<fs::File>{
            let handle=fs::OpenOptions::new().read(true).share_mode(3)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS|FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
            check_handle(&handle,&self.handle)?;
            if !handle.metadata()?.is_dir()||windows_final_path(&handle)?!=path{
                return Err(denied("Creation parent changed"))
            }
            Ok(handle)
        };
        let root=pin_dir(&path)?;
        if !same_identity(&root,&self.handle)?{return Err(denied("Creation root changed"))}
        pinned.push(root);
        for component in parent_relative.components(){
            path.push(component);
            pinned.push(pin_dir(&path)?);
        }
        let verify_parent=||->io::Result<()>{
            self.check()?;
            if self.resolve(relative,data.is_none())?!=target||
                windows_final_path(pinned.last().unwrap())?!=parent{
                return Err(denied("Creation path changed"))
            }
            Ok(())
        };
        verify_parent()?;
        match fs::symlink_metadata(&target){
            Ok(_)=>return Err(denied("Creation conflict: destination exists")),
            Err(e) if e.kind()==io::ErrorKind::NotFound=>{},
            Err(e)=>return Err(e),
        }
        check_access()?;
        verify_parent()?;
        // The exclusive OS operation remains the final collision guard,
        // even if another local writer wins the name after the preflight.
        if let Some(data)=data{
            let mut file=fs::OpenOptions::new().read(true).write(true).create_new(true).share_mode(1)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(&target)?;
            check_handle(&file,&self.handle)?;
            if !file.metadata()?.is_file()||windows_final_path(&file)?!=target{
                return Err(denied("Created file identity or path changed"))
            }
            file.write_all(data)?;
            file.sync_all()?;
            use std::io::{Seek,SeekFrom};
            file.seek(SeekFrom::Start(0))?;
            let mut actual=Vec::new();
            (&mut file).take(data.len() as u64+1).read_to_end(&mut actual)?;
            if actual!=data{return Err(denied("Created file contents differ"))}
            verify_parent()?;
        }else{
            fs::create_dir(&target)?;
            let child=pin_dir(&target)?;
            verify_parent()?;
            if fs::read_dir(&target)?.next().is_some(){return Err(denied("Created directory is not empty"))}
            drop(child);
        }
        // No unlink-on-error: a partial new object is retained for
        // inspection, rather than deleting an unproven pathname.
        Ok(())
    }

    #[cfg(all(windows,test))]
    pub(crate) fn stage_root_path_fixture(&self)->&Path{&self.path}

    #[cfg(all(windows,test))]
    pub(crate) fn stage_entry_identity_fixture(&self,relative:&Path,directory:bool)->io::Result<crate::windows_acl_recovery::Identity>{
        let target=self.resolve(relative,directory)?;
        if target==self.path{return Err(denied("Cannot select stage root as an entry"))}
        let handle=if directory{open_directory(&target)?}else{open_file(&target)?};
        check_handle(&handle,&self.handle)?;
        if windows_final_path(&handle)?!=target{return Err(denied("Stage entry path changed"))}
        self.check()?;
        crate::windows_acl_recovery::object_identity(&handle,directory)
    }

    // Test-only deletion of one captured object. Retain all ancestor
    // handles, admit only an empty directory or exact expected file
    // bytes, publish the intent through the caller while the target is
    // pinned, then mark the exact handle for deletion. No recursive
    // deletion or path-based fallback.
    #[cfg(all(windows,test))]
    pub(crate) fn delete_stage_entry_fixture(&self,relative:&Path,expected:Option<&[u8]>,
        identity:&crate::windows_acl_recovery::Identity,
        publish:impl FnOnce()->io::Result<()>,check_access:impl Fn()->io::Result<()>)->io::Result<()>{
        use std::{io::{Seek,SeekFrom},os::windows::{fs::OpenOptionsExt,io::AsRawHandle},path::Component};
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS,FILE_FLAG_OPEN_REPARSE_POINT,FILE_DISPOSITION_INFO,FileDispositionInfo,SetFileInformationByHandle};
        use crate::windows_acl_recovery::object_identity;
        let directory=expected.is_none();
        if relative.as_os_str().is_empty()||!relative.components().all(|c|matches!(c,Component::Normal(_))){
            return Err(denied("Invalid stage deletion path"))
        }
        let target=self.resolve(relative,directory)?;
        let parent=target.parent().ok_or_else(||denied("Missing deletion parent"))?;
        let parent_relative=parent.strip_prefix(&self.path).map_err(|_|denied("Deletion parent outside root"))?;
        let mut path=self.path.clone();
        let mut pinned=Vec::new();
        let pin_dir=|path:&Path|->io::Result<fs::File>{
            let handle=fs::OpenOptions::new().read(true).share_mode(3)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS|FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
            check_handle(&handle,&self.handle)?;
            if !handle.metadata()?.is_dir()||windows_final_path(&handle)?!=path{
                return Err(denied("Deletion ancestor changed"))
            }
            Ok(handle)
        };
        let root=pin_dir(&path)?;
        if !same_identity(&root,&self.handle)?{return Err(denied("Deletion root changed"))}
        pinned.push(root);
        for component in parent_relative.components(){
            path.push(component);
            pinned.push(pin_dir(&path)?);
        }
        check_access()?;
        let mut file=fs::OpenOptions::new().access_mode(0x80010000).share_mode(1)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT|if directory{FILE_FLAG_BACKUP_SEMANTICS}else{0})
            .open(&target)?;
        let verify=|file:&mut fs::File|->io::Result<()>{
            self.check()?;
            check_handle(file,&self.handle)?;
            if object_identity(file,directory)?!=*identity||windows_final_path(file)?!=target||
                windows_final_path(pinned.last().unwrap())?!=parent{
                return Err(denied("Deletion target identity or path changed"))
            }
            if let Some(expected)=expected{
                if expected.len()>4*1024*1024{return Err(denied("Deletion byte budget exceeded"))}
                file.seek(SeekFrom::Start(0))?;
                let mut actual=Vec::new();
                (&mut *file).take(expected.len() as u64+1).read_to_end(&mut actual)?;
                if actual!=expected{return Err(denied("Deletion conflict: file contents changed"))}
            }else if fs::read_dir(&target)?.next().is_some(){
                return Err(denied("Deletion conflict: directory is not empty"))
            }
            Ok(())
        };
        verify(&mut file)?;
        check_access()?;
        publish()?;
        check_access()?;
        verify(&mut file)?;
        // Windows also enforces directory emptiness when marking for
        // deletion. Do not retry with a recursive or path-based removal.
        let info=FILE_DISPOSITION_INFO{DeleteFile:true};
        if unsafe{SetFileInformationByHandle(file.as_raw_handle(),FileDispositionInfo,(&info as *const FILE_DISPOSITION_INFO).cast(),std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32)}==0{
            return Err(io::Error::last_os_error())
        }
        drop(file);
        self.check()?;
        match fs::symlink_metadata(&target){
            Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(()),
            Ok(_)=>Err(denied("Deletion outcome uncertain: destination still exists; intent retained")),
            Err(e)=>Err(e),
        }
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

    pub fn read(&self, relative: &Path, limit: u64) -> io::Result<(PathBuf, Vec<u8>)> {
        let target = self.resolve(relative, false)?;
        #[cfg(unix)]
        let file = self.open_relative(&target, false)?;
        #[cfg(not(unix))]
        let file = open_file(&target)?;
        check_handle(&file, &self.handle)?;
        if !file.metadata()?.is_file() { return Err(denied("Only regular remote files can be read")); }
        let mut bytes = Vec::new();
        file.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit { return Err(denied("Remote file exceeds guarded read limit")); }
        self.check()?;
        Ok((target, bytes))
    }
}


#[cfg(all(windows,test))]
pub(crate) struct WindowsWriteFixture{
    pub(crate) file:fs::File,
    _directories:Vec<fs::File>,
}

#[cfg(all(windows,test))]
fn windows_final_path(file:&fs::File)->io::Result<PathBuf>{
    use std::{ffi::OsString,os::windows::{ffi::OsStringExt,io::AsRawHandle}};
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
    let mut buffer=vec![0u16;32768];
    let length=unsafe{GetFinalPathNameByHandleW(file.as_raw_handle(),buffer.as_mut_ptr(),buffer.len() as u32,0)};
    if length==0{return Err(io::Error::last_os_error())}
    if length as usize>=buffer.len(){return Err(denied("Write capability path too long"))}
    Ok(PathBuf::from(OsString::from_wide(&buffer[..length as usize])))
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
