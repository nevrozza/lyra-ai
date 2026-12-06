//! Unix Node file operations anchored to directory descriptors.
//! A concurrent local rename can still move a directory after its last
//! identity check; this is not a transaction against arbitrary local writers.
use std::{
    ffi::{CStr, CString, OsStr},
    fs,
    io::{self, Read, Write},
    os::{fd::{AsRawFd, FromRawFd, IntoRawFd}, unix::{ffi::OsStrExt, fs::{MetadataExt, PermissionsExt}}},
    path::{Component, Path},
};

use super::{Root, check_handle, denied, same_identity};

fn name(value: &OsStr) -> io::Result<CString> {
    CString::new(value.as_bytes()).map_err(|_| denied("NUL in remote path"))
}

fn open_entry(root: &Root, parent: &fs::File, name: &CStr, directory: bool) -> io::Result<fs::File> {
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatat(parent.as_raw_fd(), name.as_ptr(), &mut stat, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let expected = if directory { libc::S_IFDIR } else { libc::S_IFREG };
    if stat.st_mode & libc::S_IFMT != expected {
        return Err(denied("Remote path contains a non-regular entry"));
    }
    let flags = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK
        | if directory { libc::O_DIRECTORY } else { 0 };
    let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 { return Err(io::Error::last_os_error()); }
    let file = unsafe { fs::File::from_raw_fd(fd) };
    check_handle(&file, &root.handle)?;
    let meta = file.metadata()?;
    if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
        return Err(denied("Remote path changed while opening"));
    }
    Ok(file)
}

impl Root {
    pub(super) fn open_relative(&self, target: &Path, directory: bool) -> io::Result<fs::File> {
        let relative = target.strip_prefix(&self.path).map_err(|_| denied("Remote path escaped workspace"))?;
        let mut parts = relative.components().peekable();
        let mut parent = self.handle.try_clone()?;
        while let Some(part) = parts.next() {
            let Component::Normal(component) = part else { return Err(denied("Invalid remote component")); };
            parent = open_entry(self, &parent, &name(component)?, directory || parts.peek().is_some())?;
        }
        Ok(parent)
    }

    fn check_directory(&self, path: &Path, handle: &fs::File) -> io::Result<()> {
        self.check()?;
        let current = self.open_relative(path, true)?;
        if !same_identity(&current, handle)? {
            return Err(denied("Remote directory changed during operation"));
        }
        Ok(())
    }

    fn ensure_directory(&self, target: &Path, check_access: &impl Fn() -> io::Result<()>) -> io::Result<fs::File> {
        let relative = target.strip_prefix(&self.path).map_err(|_| denied("Remote path escaped workspace"))?;
        let mut parent = self.handle.try_clone()?;
        let mut path = self.path.clone();
        for part in relative.components() {
            let Component::Normal(component) = part else { return Err(denied("Invalid remote component")); };
            let component_name = name(component)?;
            check_access()?;
            self.check_directory(&path, &parent)?;
            let child = match open_entry(self, &parent, &component_name, true) {
                Ok(child) => child,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    // Create only relative to the already checked descriptor.
                    if unsafe { libc::mkdirat(parent.as_raw_fd(), component_name.as_ptr(), 0o777) } != 0 {
                        let error = io::Error::last_os_error();
                        if error.kind() != io::ErrorKind::AlreadyExists { return Err(error); }
                    }
                    open_entry(self, &parent, &component_name, true)?
                }
                Err(error) => return Err(error),
            };
            path.push(component);
            parent = child;
        }
        self.check_directory(target, &parent)?;
        Ok(parent)
    }

    pub(super) fn mkdir_exclusive(&self, child: &Path) -> io::Result<Root> {
        let component = name(child.as_os_str())?;
        // Never accept EEXIST. An existing directory requires an explicit
        // owner registration, even if it appeared concurrently.
        if unsafe { libc::mkdirat(self.handle.as_raw_fd(), component.as_ptr(), 0o700) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let handle = open_entry(self, &self.handle, &component, true)?;
        Ok(Root { path: self.path.join(child), handle })
    }

    pub(crate) fn mkdir(&self, relative: &Path, check_access: impl Fn() -> io::Result<()>) -> io::Result<()> {
        let target = self.resolve(relative, true)?;
        self.ensure_directory(&target, &check_access)?;
        check_access()
    }

    pub(crate) fn replace(&self, relative: &Path, content: &[u8], expected: Option<&[u8]>,
        limit: u64, check_access: impl Fn() -> io::Result<()>) -> io::Result<()> {
        if content.len() as u64 > limit { return Err(denied("Remote file exceeds guarded write limit")); }
        self.replace_with(relative,expected,limit,false,check_access,|file|file.write_all(content))
    }

    pub(super) fn replace_with(&self,relative:&Path,expected:Option<&[u8]>,limit:u64,existing_parent:bool,
        check_access:impl Fn()->io::Result<()>,write:impl FnOnce(&mut fs::File)->io::Result<()>)->io::Result<()>{
        let target = self.resolve(relative, false)?;
        let parent_path = target.parent().ok_or_else(|| denied("Missing remote parent"))?;
        let filename = name(target.file_name().ok_or_else(|| denied("Missing remote filename"))?)?;
        check_access()?;
        let parent = if existing_parent{self.open_relative(parent_path,true)?}else{self.ensure_directory(parent_path, &check_access)?};
        let before = self.checked_current(&parent, &filename, expected, limit)?;
        let mut temp = Temporary::new(self, &parent)?;
        write(&mut temp.file)?;
        if let Some(old) = &before {
            // Preserve ordinary permission bits, never propagate setuid/setgid.
            temp.file.set_permissions(fs::Permissions::from_mode(old.metadata()?.mode() & 0o777))?;
        }
        temp.file.sync_all()?;

        self.check_directory(parent_path, &parent)?;
        let current = self.checked_current(&parent, &filename, expected, limit)?;
        if let (Some(before), Some(current)) = (&before, &current) {
            if !same_identity(before, current)? {
                return Err(denied("FILE_CHANGED: remote file was replaced during the edit"));
            }
        }
        check_handle(&temp.file, &self.handle)?;
        let named_temp = open_entry(self, &parent, &temp.name, false)?;
        if !same_identity(&named_temp, &temp.file)? {
            return Err(denied("Remote temporary file changed"));
        }
        check_access()?;
        self.check_directory(parent_path, &parent)?;
        if expected.is_some() {
            // Atomic directory-entry replacement; no writes to the original
            // inode. POSIX rename is not compare-and-swap against other writers.
            if unsafe { libc::renameat(parent.as_raw_fd(), temp.name.as_ptr(), parent.as_raw_fd(), filename.as_ptr()) } != 0 {
                return Err(io::Error::last_os_error());
            }
            temp.unlink_on_drop = false;
        } else {
            // Portable no-clobber publication: link fails if a destination
            // appeared during preparation, then remove the private temp name.
            if unsafe { libc::linkat(parent.as_raw_fd(), temp.name.as_ptr(), parent.as_raw_fd(), filename.as_ptr(), 0) } != 0 {
                let error = io::Error::last_os_error();
                return Err(if error.kind() == io::ErrorKind::AlreadyExists {
                    denied("FILE_CHANGED: a file appeared during creation; read it before editing")
                } else { error });
            }
            if unsafe { libc::unlinkat(parent.as_raw_fd(), temp.name.as_ptr(), 0) } != 0 {
                return Err(io::Error::other("Remote file was published but temporary name cleanup failed; inspect before retrying"));
            }
            temp.unlink_on_drop = false;
        }
        self.check_directory(parent_path, &parent)?;
        check_access()
    }

    pub(crate) fn delete_entry(&self, relative:&Path, directory:bool, expected:Option<&[u8]>, limit:u64,
        check_access:impl Fn()->io::Result<()>)->io::Result<()>{
        let target=self.resolve(relative,directory)?;
        let parent_path=target.parent().ok_or_else(||denied("Missing remote parent"))?;
        let filename=name(target.file_name().ok_or_else(||denied("Missing remote filename"))?)?;
        check_access()?;
        let parent=self.open_relative(parent_path,true)?;
        let entry=open_entry(self,&parent,&filename,directory).map_err(|error|if error.kind()==io::ErrorKind::NotFound{
            crate::write_scope::reject_edit("DELETE_MISSING","Entry no longer exists; inspect the directory.")
        }else{error})?;
        if !directory{
            let before=self.checked_current(&parent,&filename,expected,limit)?.ok_or_else(||denied("Missing delete target"))?;
            if !same_identity(&entry,&before)?{return Err(denied("FILE_CHANGED: file was replaced before deletion"))}
        }
        check_access()?;
        self.check_directory(parent_path,&parent)?;
        let current=open_entry(self,&parent,&filename,directory)?;
        if !same_identity(&entry,&current)?{return Err(denied("FILE_CHANGED: entry changed before deletion"))}
        if !directory{
            let latest=self.checked_current(&parent,&filename,expected,limit)?.ok_or_else(||denied("Missing delete target"))?;
            if !same_identity(&current,&latest)?{return Err(denied("FILE_CHANGED: entry changed before deletion"))}
        }
        if unsafe{libc::unlinkat(parent.as_raw_fd(),filename.as_ptr(),if directory{libc::AT_REMOVEDIR}else{0})}!=0{
            let error=io::Error::last_os_error();
            return Err(if directory&&matches!(error.raw_os_error(),Some(libc::ENOTEMPTY)|Some(libc::EEXIST)){
                crate::write_scope::reject_edit("DIRECTORY_NOT_EMPTY","List the directory and remove individual intended entries first.")
            }else if error.kind()==io::ErrorKind::NotFound{
                crate::write_scope::reject_edit("DELETE_MISSING","Entry no longer exists; inspect the directory.")
            }else{error});
        }
        self.check_directory(parent_path,&parent)?;
        check_access()
    }

    fn checked_current(&self, parent: &fs::File, filename: &CStr, expected: Option<&[u8]>, limit: u64)
        -> io::Result<Option<fs::File>> {
        let file = match open_entry(self, parent, filename, false) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound && expected.is_none() => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound =>
                return Err(denied("FILE_CHANGED: remote file disappeared during edit")),
            Err(error) => return Err(error),
        };
        let Some(expected) = expected else {
            return Err(denied("FILE_CHANGED: a file appeared during creation; read it before editing"));
        };
        let mut bytes = Vec::new();
        (&file).take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit || bytes.as_slice() != expected {
            return Err(denied("FILE_CHANGED: remote file changed during edit; read it again"));
        }
        Ok(Some(file))
    }

    pub fn list(&self, relative: Option<&Path>) -> io::Result<serde_json::Value> {
        let target = match relative {
            Some(path) => self.resolve(path, true)?,
            None => self.path.clone(),
        };
        self.check()?;
        #[cfg(target_os = "linux")]
        crate::sandbox::reject_nested_mounts(&self.path, &target)?;
        let directory = self.open_relative(&target, true)?;
        // Open a fresh description so enumeration never shares the root
        // descriptor's directory offset across RPC calls.
        let scan = open_entry(self, &directory, c".", true)?;
        let fd = scan.into_raw_fd();
        let stream = unsafe { libc::fdopendir(fd) };
        if stream.is_null() {
            let error = io::Error::last_os_error();
            unsafe { libc::close(fd); }
            return Err(error);
        }
        let stream = DirectoryStream(stream);
        let mut entries = Vec::new();
        let mut truncated = false;
        loop {
            let entry = next_entry(&stream)?;
            let Some(entry) = entry else { break; };
            let entry_name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
            if entry_name.to_bytes() == b"." || entry_name.to_bytes() == b".." { continue; }
            if entries.len() == 1000 { truncated = true; break; }
            let mut stat: libc::stat = unsafe { std::mem::zeroed() };
            if unsafe { libc::fstatat(directory.as_raw_fd(), entry_name.as_ptr(), &mut stat, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::NotFound { continue; }
                return Err(error);
            }
            let kind = match stat.st_mode & libc::S_IFMT {
                libc::S_IFLNK => "symlink",
                libc::S_IFDIR => "directory",
                libc::S_IFREG => "file",
                _ => "other",
            };
            entries.push(serde_json::json!({"name":entry_name.to_string_lossy(),"type":kind}));
        }
        self.check_directory(&target, &directory)?;
        Ok(serde_json::json!({"entries":entries,"truncated":truncated}))
    }
}

struct Temporary<'a> {
    parent: &'a fs::File,
    name: CString,
    file: fs::File,
    unlink_on_drop: bool,
}

impl<'a> Temporary<'a> {
    fn new(root: &Root, parent: &'a fs::File) -> io::Result<Self> {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|error| denied(error.to_string()))?;
        let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        let name = CString::new(format!(".lyra-tmp-{suffix}")).map_err(|_| denied("Invalid temporary filename"))?;
        let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(),
            libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC, 0o600) };
        if fd < 0 { return Err(io::Error::last_os_error()); }
        let temporary = Self { parent, name, file:unsafe { fs::File::from_raw_fd(fd) }, unlink_on_drop:true };
        check_handle(&temporary.file, &root.handle)?;
        Ok(temporary)
    }
}

impl Drop for Temporary<'_> {
    fn drop(&mut self) {
        if self.unlink_on_drop {
            // Do not unlink another local writer's replacement of our name.
            let mut stat: libc::stat = unsafe { std::mem::zeroed() };
            if unsafe { libc::fstatat(self.parent.as_raw_fd(), self.name.as_ptr(), &mut stat, libc::AT_SYMLINK_NOFOLLOW) } == 0
                && self.file.metadata().is_ok_and(|meta| meta.ino() == stat.st_ino as u64 && meta.dev() == stat.st_dev as u64) {
                unsafe { libc::unlinkat(self.parent.as_raw_fd(), self.name.as_ptr(), 0); }
            }
        }
    }
}

struct DirectoryStream(*mut libc::DIR);
impl Drop for DirectoryStream {
    fn drop(&mut self) { unsafe { libc::closedir(self.0); } }
}

fn next_entry(stream: &DirectoryStream) -> io::Result<Option<*mut libc::dirent>> {
    // readdir returns NULL for both EOF and failure. Clear errno first on
    // supported Unix hosts; unsupported Unix variants fail closed.
    #[cfg(target_os = "linux")]
    let errno = unsafe { libc::__errno_location() };
    #[cfg(target_os = "macos")]
    let errno = unsafe { libc::__error() };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let errno: *mut libc::c_int = return Err(denied("Remote directory listing unavailable on this Unix platform"));
    unsafe { *errno = 0; }
    let entry = unsafe { libc::readdir(stream.0) };
    if !entry.is_null() { return Ok(Some(entry)); }
    let code = unsafe { *errno };
    if code != 0 { return Err(io::Error::from_raw_os_error(code)); }
    Ok(None)
}
