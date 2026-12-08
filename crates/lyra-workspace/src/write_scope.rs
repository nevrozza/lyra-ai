use std::{
    collections::HashMap,
    fs, io,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

use serde::Deserialize;

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

// Only deterministic rejections produced before any filesystem mutation
// may be reported to a worker as safe to correct. Do not infer this from
// io::ErrorKind or arbitrary error text after a commit attempt.
#[derive(Debug)]
struct EditRejected { code: &'static str, detail: &'static str }

impl std::fmt::Display for EditRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}
impl std::error::Error for EditRejected {}

pub(crate) fn reject_edit(code: &'static str, detail: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, EditRejected { code, detail })
}

pub fn recoverable_edit_code(error: &io::Error) -> Option<&'static str> {
    error.get_ref()?.downcast_ref::<EditRejected>().map(|error| error.code)
}

pub fn resolve(root: &Path, path: &Path, directory: bool) -> io::Result<PathBuf> {
    let invalid_path = || invalid(format!("Недопустимый путь для записи: {}", path.display()));
    if path.as_os_str().is_empty()
        || path.components().any(|part| match part {
            Component::Normal(name) => {
                let name = name.to_string_lossy();
                name.contains([':', '\\', '\n', '\r', '\0'])
                    || (cfg!(windows)
                        && (name.ends_with(['.', ' '])
                            || name.split('.').next().is_some_and(windows_device_name)))
            }
            _ => true,
        })
    {
        return Err(invalid_path());
    }

    let mut target = root.canonicalize()?;
    let mut parts = path.components().peekable();
    while let Some(part) = parts.next() {
        target.push(part);
        let last = parts.peek().is_none();
        match fs::symlink_metadata(&target) {
            Ok(metadata) if (last && !directory && metadata.is_file()) || ((!last || directory) && metadata.is_dir()) => {
                let resolved = target.canonicalize()?;
                // Windows also exposes junctions and reparse points as directories.
                if resolved.parent() != target.parent()
                    || !resolved
                        .file_name()
                        .zip(target.file_name())
                        .is_some_and(|(a, b)| {
                            crate::path_key(Path::new(a)) == crate::path_key(Path::new(b))
                        })
                {
                    return Err(invalid_path());
                }
                target = resolved;
            }
            Ok(_) => return Err(invalid_path()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                target.extend(parts);
                break;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(target)
}

fn windows_device_name(name: &str) -> bool {
    let name = name.trim_end().to_ascii_uppercase();
    matches!(
        name.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || name
        .strip_prefix("COM")
        .or_else(|| name.strip_prefix("LPT"))
        .is_some_and(|number| {
            matches!(
                number,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

#[derive(Deserialize)]
struct Replacement {
    #[serde(rename = "oldText")]
    old: String,
    #[serde(rename = "newText")]
    new: String,
}

#[derive(Deserialize)]
#[serde(tag = "tool", rename_all = "snake_case")]
enum Mutation {
    Mkdir { path: PathBuf },
    CopySkillResource { path: PathBuf, skill: String, source: String },
    Write {
        path: PathBuf,
        content: String,
    },
    Edit {
        path: PathBuf,
        edits: Vec<Replacement>,
    },
}

impl Mutation {
    fn path(&self) -> &Path {
        match self {
            Self::Write { path, .. } | Self::Edit { path, .. } | Self::Mkdir { path } | Self::CopySkillResource { path, .. } => path,
        }
    }
}

const FILE_LIMIT: usize = 4 * 1024 * 1024;
/// Read-only media intake; does not increase guarded text or mutation limits.
pub const SCOPED_IMAGE_FILE_LIMIT:usize=32*1024*1024;
fn image_mime(bytes:&[u8])->Option<&'static str>{
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") { Some("image/png") }
            else if bytes.starts_with(&[0xff, 0xd8, 0xff]) { Some("image/jpeg") }
            else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") { Some("image/gif") }
            else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") { Some("image/webp") }
            else { None }
}

const READ_LIMIT: usize = 48 * 1024;
// Client Pi has a 2 MiB per-result transport bound. Keep a separate,
// smaller text and JSON budget for scoped worker reads.
const SCOPED_READ_LIMIT: usize = 128 * 1024;
pub const SCOPED_READ_RESULT_LIMIT: usize = 256 * 1024;
// Every page must fit before its version is recorded. Six such pages fit
// within the existing aggregate guarded result limit, including metadata.
pub const BATCH_READ_MAX_FILES: usize = 6;
pub const BATCH_READ_PAGE_RESULT_LIMIT: usize = 32 * 1024;
const BATCH_READ_PAGE_TEXT_LIMIT: usize = 12 * 1024;

#[derive(Debug)]
struct ScopedReadResultTooLarge;

impl std::fmt::Display for ScopedReadResultTooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Guarded read result exceeds 256 KiB after JSON encoding")
    }
}
impl std::error::Error for ScopedReadResultTooLarge {}

pub fn scoped_read_result_too_large(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|e| e.is::<ScopedReadResultTooLarge>())
}
const VERSION_BUDGET: usize = 32 * 1024 * 1024;

#[derive(Default)]
pub struct FileVersions {
    // Compare the actual bytes, not mtimes or a potentially colliding hash.
    seen: HashMap<PathBuf, Version>,
    conflicts: std::collections::BTreeMap<PathBuf, String>,
    bytes: usize,
}

struct Version {
    bytes: Vec<u8>,
    full: bool,
    delete_only: bool,
}

#[derive(Deserialize)]
struct ReadRequest {
    path: PathBuf,
    offset: Option<usize>,
    limit: Option<usize>,
    #[serde(default)]
    for_delete: bool,
}

impl FileVersions {
    /// Arbitrary terminal writes do not produce guarded byte receipts.
    /// Forget previously inspected versions, but never erase unresolved
    /// conflicts: they still need explicit reconciliation.
    pub fn invalidate_reads(&mut self){self.seen.clear();self.bytes=0;}
    pub fn unresolved_conflicts(&self) -> Option<String> {
        if self.conflicts.is_empty() { return None; }
        let mut text = format!("Unresolved file conflicts ({}):", self.conflicts.len());
        for (path, error) in self.conflicts.iter().take(8) {
            text.push_str(&format!("\n- {}: {}", path.display(), error));
        }
        if self.conflicts.len() > 8 { text.push_str("\nAdditional conflicts omitted."); }
        Some(text)
    }

    pub fn conflict(&mut self, target: &Path, error: &io::Error) {
        let message = error.to_string();
        if ["FILE_LOCKED:", "FILE_CHANGED:", "READ_REQUIRED:"].iter().any(|prefix| message.starts_with(*prefix)) {
            self.conflicts.insert(crate::path_key(target), message);
        }
    }

    fn remember(&mut self, path: &Path, bytes: Vec<u8>, full: bool) {
        let key = crate::path_key(path);
        if let Some(old) = self.seen.remove(&key) {
            self.bytes -= old.bytes.len();
        }
        if self.bytes + bytes.len() > VERSION_BUDGET || self.seen.len() >= 4096 {
            // Forgotten versions fail closed: another read is needed before writing.
            self.seen.clear();
            self.bytes = 0;
        }
        self.bytes += bytes.len();
        self.seen.insert(key, Version { bytes, full, delete_only:false });
    }

    /// Remote sessions may read only inside their explicitly authorized root.
    /// Keep the existing local read semantics unchanged for Pi skills/context.
    pub fn read_scoped(&mut self, root: &crate::remote_fs::Root, request: &str) -> io::Result<serde_json::Value> {
        let input: ReadRequest = serde_json::from_str(request)?;
        let limit=if input.for_delete{FILE_LIMIT}else{SCOPED_IMAGE_FILE_LIMIT};
        let (target, bytes) = root.read(&input.path, limit as u64)?;
        if bytes.len()>FILE_LIMIT&&image_mime(&bytes).is_none(){
            return Err(reject_edit("FILE_TOO_LARGE","Non-image file exceeds the 4 MiB guarded file limit."))
        }
        if input.for_delete {
            let size=bytes.len();
            let key=crate::path_key(&target);
            let existing=self.seen.get(&key).is_some_and(|v|!v.delete_only&&v.bytes==bytes);
            if !existing{
                self.remember(&target,bytes,false);
                self.seen.get_mut(&key).expect("recorded version").delete_only=true;
            }
            return Ok(serde_json::json!({"text":format!("File inspected for deletion ({size} bytes). This does not authorize edits or replacement.")}))
        }
        self.render_read(input, &target, bytes, SCOPED_READ_LIMIT, Some(SCOPED_READ_RESULT_LIMIT))
    }

    /// Text-only page for the typed batch tool. Use the same version
    /// receipt as a direct read, but only after its bounded page can be returned.
    pub fn read_scoped_batch_page(&mut self, root: &crate::remote_fs::Root, request: &str) -> io::Result<serde_json::Value> {
        let input: ReadRequest = serde_json::from_str(request)?;
        if input.for_delete { return Err(invalid("Batch reads do not inspect files for deletion")); }
        let (target, bytes) = root.read(&input.path, FILE_LIMIT as u64)?;
        if image_mime(&bytes).is_some() { return Err(invalid("Use direct read for images")); }
        self.render_read(input, &target, bytes, BATCH_READ_PAGE_TEXT_LIMIT, Some(BATCH_READ_PAGE_RESULT_LIMIT))
    }

    pub fn read(&mut self, root: &Path, request: &str) -> io::Result<serde_json::Value> {
        let input: ReadRequest = serde_json::from_str(request)?;
        let path = if input.path.is_absolute() { input.path.clone() } else { root.join(&input.path) };
        let target = path.canonicalize()?;
        let bytes = read_bytes(&target)?;
        self.render_read(input, &target, bytes, READ_LIMIT, None)
    }

    fn render_read(&mut self, input: ReadRequest, target: &Path, bytes: Vec<u8>, text_limit: usize, result_limit: Option<usize>) -> io::Result<serde_json::Value> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let key = crate::path_key(target);
        let old_full = self.seen.get(&key).is_some_and(|old| old.full && old.bytes == bytes);
        // Keep ordinary image reads available; file edits themselves remain text-only.
        let mime = image_mime(&bytes);
        if let Some(mime) = mime {
            return Ok(serde_json::json!({"image": STANDARD.encode(&bytes), "mime": mime}));
        }
        let source = std::str::from_utf8(&bytes).map_err(|_| invalid("File is not UTF-8 text or a supported image"))?;
        let start = input.offset.unwrap_or(1).max(1) - 1;
        // A path-only read means the whole file up to the byte budget.
        // Explicit ranges retain their existing maximum.
        let max_lines = input.limit.map(|limit| limit.clamp(1, 2000)).unwrap_or(usize::MAX);
        let mut output = String::new();
        let mut lines = source.split_inclusive('\n');
        for _ in 0..start {
            if lines.next().is_none() { return Err(invalid("Read offset is beyond end of file")); }
        }
        let mut count = 0;
        let mut partial_line = false;
        for line in lines.by_ref().take(max_lines) {
            if output.len() + line.len() > text_limit {
                if count == 0 {
                    output.push_str(&line[..line.floor_char_boundary(text_limit)]);
                    partial_line = true;
                }
                // The unreturned line must be included on the next read.
                break;
            }
            output.push_str(line);
            count += 1;
        }
        let full = start == 0 && output.len() == source.len();
        // Compare by byte count to account for a consumed-but-not-returned line.
        let prefix_bytes: usize = source.split_inclusive('\n').take(start).map(str::len).sum();
        let more = prefix_bytes + output.len() < source.len();
        if partial_line {
            output.push_str("\n[Read clipped within a long line. Use targeted search/edit; full replacement requires a complete read.]");
        } else if more {
            output.push_str(&format!("\n[More text available: read with offset={}.]", start + count + 1));
        }
        let result = serde_json::json!({"text": output});
        // Never grant a new read version for text the caller cannot receive.
        // In particular, do not upgrade a failed whole-file read to full.
        if let Some(limit) = result_limit {
            if serde_json::to_vec(&result)?.len() > limit {
                return Err(io::Error::other(ScopedReadResultTooLarge));
            }
        }
        self.remember(target, bytes, full || old_full);
        Ok(result)
    }

    /// Delete one explicitly named file or empty directory with the same
    /// session claim and read-version checks as edits. No recursive deletion.
    pub fn delete_scoped(&mut self, root:&crate::remote_fs::Root, relative:&Path, directory:bool, check_access:impl Fn()->io::Result<()>)->io::Result<()>{
        let target=root.resolve(relative,directory)?;
        let result=(||{
            check_access()?;
            let current=if directory{None}else{
                let (actual,bytes)=root.read(relative,FILE_LIMIT as u64).map_err(|error|if error.kind()==io::ErrorKind::NotFound{reject_edit("DELETE_MISSING","File no longer exists; inspect the directory.")}else{error})?;
                if actual!=target{return Err(invalid("FILE_CHANGED: remote path changed during read"))}
                match self.seen.get(&crate::path_key(&target)){
                    Some(old) if old.bytes==bytes=>{},
                    Some(_)=>return Err(invalid("FILE_CHANGED: file changed since inspection; inspect again before deleting.")),
                    None=>return Err(invalid("READ_REQUIRED: inspect the file with read before deletion.")),
                }
                Some(bytes)
            };
            root.delete_entry(relative,directory,current.as_deref(),FILE_LIMIT as u64,&check_access)
        })();
        if let Err(error)=&result{self.conflict(&target,error);}else{
            let key=crate::path_key(&target);
            if let Some(old)=self.seen.remove(&key){self.bytes-=old.bytes.len();}
            self.conflicts.remove(&key);
        }
        result
    }

    /// Cheap version/existence check before a worker generates mutation text.
    /// The caller serializes this with cooperating mutations and owns the
    /// file reservation. The actual mutation MUST still revalidate.
    pub fn preflight_scoped(&mut self, root:&crate::remote_fs::Root, relative:&Path, intent:&str)->io::Result<()>{
        let target=root.resolve(relative,false)?;
        let result=(||{
            let current=match root.read(relative,FILE_LIMIT as u64){
                Ok((actual,bytes)) if actual==target=>Some(bytes),
                Ok(_)=>return Err(invalid("FILE_CHANGED: remote path changed during read")),
                Err(error) if error.kind()==io::ErrorKind::NotFound=>None,
                Err(error)=>return Err(error),
            };
            match intent{
                "create" if current.is_some()=>Err(invalid("READ_REQUIRED: target already exists; read it and use edit or replace intent")),
                "create"=>self.validate(&target,None,true),
                "edit" if current.is_none()=>Err(invalid("FILE_CHANGED: target does not exist; inspect it before choosing create")),
                "replace" if current.is_none()=>Err(invalid("FILE_CHANGED: target does not exist; inspect it before choosing create")),
                "edit"=>self.validate(&target,current.as_deref(),false),
                "replace"=>self.validate(&target,current.as_deref(),true),
                _=>Err(invalid("Expected create, edit or replace intent")),
            }
        })();
        if let Err(error)=&result{self.conflict(&target,error);}
        result
    }

    fn validate(&self, target: &Path, current: Option<&[u8]>, replacing: bool) -> io::Result<()> {
        let seen = self.seen.get(&crate::path_key(target));
        match (seen, current) {
            (Some(old), _) if old.delete_only=>Err(invalid("READ_REQUIRED: deletion-only inspection does not authorize editing; read actual contents first.")),
            (Some(old), Some(now)) if old.bytes.as_slice() != now =>
                Err(invalid("FILE_CHANGED: file changed since your last read. Read it again, reconcile all changes, then retry.")),
            (Some(_), None) => Err(invalid("FILE_CHANGED: file disappeared since your last read. Inspect the current state and report if needed.")),
            (None, Some(_)) => Err(invalid("READ_REQUIRED: read the existing file before changing it; do not overwrite unseen content.")),
            (Some(old), Some(_)) if replacing && !old.full =>
                Err(invalid("READ_REQUIRED: full replacement needs a complete read of the existing file. Use targeted edit after reading the relevant lines instead.")),
            (None, None) if !replacing => Err(reject_edit("EDIT_TARGET_MISSING", "File does not exist. List its parent and use create intent if appropriate.")),
            _ => Ok(()),
        }
    }
}

/// Unix Node uses the same edit/version semantics as ordinary Lyra, but
/// never hands an absolute target to the local path-based mutation helper.
#[cfg(unix)]
pub fn mutate_scoped(
    root: &crate::remote_fs::Root,
    versions: &mut FileVersions,
    request: &str,
    check_access: impl Fn() -> io::Result<()>,
) -> io::Result<()> {
    let change: Mutation = serde_json::from_str(request)?;
    let relative = change.path().to_path_buf();
    let target = root.resolve(&relative, matches!(&change, Mutation::Mkdir { .. }))?;
    let result = (|| {
        check_access()?;
        if matches!(&change, Mutation::Mkdir { .. }) {
            return root.mkdir(&relative, &check_access);
        }
        if matches!(&change, Mutation::CopySkillResource { .. }) {
            return Err(invalid("Remote skill copying is not available"));
        }
        let current = match root.read(&relative, FILE_LIMIT as u64) {
            Ok((actual, bytes)) if actual == target => Some(bytes),
            Ok(_) => return Err(invalid("FILE_CHANGED: remote path changed during read")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let replacing = matches!(&change, Mutation::Write { .. });
        versions.validate(&target, current.as_deref(), replacing)?;
        let full = replacing || versions.seen.get(&crate::path_key(&target)).is_some_and(|old| old.full);
        let content = match change {
            Mutation::Write { content, .. } => content,
            Mutation::Edit { edits, .. } => edited_content(
                std::str::from_utf8(current.as_deref().ok_or_else(|| invalid("File does not exist"))?)
                    .map_err(|_| reject_edit("EDIT_NOT_TEXT", "Only UTF-8 text can be edited; do not overwrite a binary file."))?, edits)?,
            _ => return Err(invalid("Unsupported remote mutation")),
        };
        if content.len() > FILE_LIMIT { return Err(reject_edit("FILE_TOO_LARGE", "Result exceeds the 4 MiB guarded file limit; report the limitation or split the work into separate files.")); }
        root.replace(&relative, content.as_bytes(), current.as_deref(), FILE_LIMIT as u64, &check_access)?;
        versions.remember(&target, content.into_bytes(), full);
        Ok(())
    })();
    if let Err(error) = &result {
        versions.conflict(&target, error);
    } else {
        versions.conflicts.remove(&crate::path_key(&target));
    }
    result
}

fn read_bytes(path: &Path) -> io::Result<Vec<u8>> {
    if !fs::metadata(path)?.is_file() {
        return Err(invalid("Only regular files can be read"));
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?.take((FILE_LIMIT + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > FILE_LIMIT {
        return Err(invalid("File exceeds the 4 MiB guarded file limit. Report the limitation instead of bypassing it with shell writes."));
    }
    Ok(bytes)
}

fn target_path(roots: &[PathBuf], root: &Path, path: &Path, directory: bool) -> io::Result<PathBuf> {
    if !path.is_absolute() {
        return resolve(root, path, directory);
    }
    for folder in std::iter::once(root).chain(roots.iter().map(PathBuf::as_path)) {
        let canonical = folder.canonicalize()?;
        if let Ok(relative) = path.strip_prefix(folder).or_else(|_| path.strip_prefix(&canonical)) {
            return resolve(folder, relative, directory);
        }
    }
    Err(invalid("Absolute path is outside the registered project folders."))
}

#[cfg(test)]
pub fn mutate(
    root: &Path,
    roots: &[PathBuf],
    versions: &mut FileVersions,
    request: &str,
    claim: impl FnOnce(&Path) -> io::Result<bool>,
    release: impl FnOnce(&Path),
) -> io::Result<()> {
    mutate_with_resolver(root, roots, |_, _| Err(invalid("Skill copying is not available")), versions, request, claim, release)
}

pub fn mutate_with_resolver(
    root: &Path,
    roots: &[PathBuf],
    resolve_skill: impl FnOnce(&str, &str) -> io::Result<PathBuf>,
    versions: &mut FileVersions,
    request: &str,
    claim: impl FnOnce(&Path) -> io::Result<bool>,
    release: impl FnOnce(&Path),
) -> io::Result<()> {
    let change: Mutation = serde_json::from_str(request)?;
    let directory = matches!(&change, Mutation::Mkdir { .. });
    let target = target_path(roots, root, change.path(), directory)?;
    // An existing directory is a no-op, not an exclusive reservation of its subtree.
    if directory && target.is_dir() {
        versions.conflicts.remove(&crate::path_key(&target));
        return Ok(());
    }
    // All cooperating Lyra writers acquire this lock before the version check.
    let newly_claimed = match claim(&target) {
        Ok(claimed) => claimed,
        Err(error) => { versions.conflict(&target, &error); return Err(error); }
    };
    if directory {
        // Coordinate creation with file mutations, but release this transient
        // directory claim immediately; unrelated children remain independent.
        let result = fs::create_dir_all(&target);
        if newly_claimed { release(&target); }
        if let Err(error) = &result { versions.conflict(&target, error); }
        else { versions.conflicts.remove(&crate::path_key(&target)); }
        return result;
    }
    let result = (|| {
        if let Mutation::CopySkillResource { skill, source, .. } = &change {
            let source = resolve_skill(skill, source)?;
            // Create only: never overwrite any existing project file, even a
            // binary one that cannot be read through the text tool.
            return copy_resource(&source, &target);
        }
        let current = match read_bytes(&target) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let replacing = matches!(&change, Mutation::Write { .. });
        versions.validate(&target, current.as_deref(), replacing)?;
        let full = replacing || versions.seen.get(&crate::path_key(&target)).is_some_and(|old| old.full);
        let content = match change {
            Mutation::Mkdir { .. } | Mutation::CopySkillResource { .. } => unreachable!("handled above"),
            Mutation::Write { content, .. } => content,
            Mutation::Edit { edits, .. } => edited_content(
                std::str::from_utf8(current.as_deref().ok_or_else(|| invalid("File does not exist"))?)
                    .map_err(|_| reject_edit("EDIT_NOT_TEXT", "Only UTF-8 text can be edited; do not overwrite a binary file."))?, edits)?,
        };
        if content.len() > FILE_LIMIT { return Err(reject_edit("FILE_TOO_LARGE", "Result exceeds the 4 MiB guarded file limit; report the limitation or split the work into separate files.")); }
        replace_file(&target, &content, current.as_deref())?;
        versions.remember(&target, content.into_bytes(), full);
        Ok(())
    })();
    // A failed first mutation did not earn ownership. Existing locks remain.
    if let Err(error) = &result {
        if newly_claimed { release(&target); }
        versions.conflict(&target, error);
    } else {
        versions.conflicts.remove(&crate::path_key(&target));
    }
    result
}

fn copy_resource(source: &Path, target: &Path) -> io::Result<()> {
    const RESOURCE_LIMIT: u64 = 64 * 1024 * 1024;
    match fs::symlink_metadata(target) {
        Ok(_) => return Err(invalid("Destination already exists; choose a new path")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut input = fs::File::open(source)?.take(RESOURCE_LIMIT + 1);
    let parent = target.parent().expect("file parent");
    fs::create_dir_all(parent)?;
    let mut output = tempfile::NamedTempFile::new_in(parent)?;
    if io::copy(&mut input, &mut output)? > RESOURCE_LIMIT {
        return Err(invalid("Skill resource exceeds the 64 MiB copy limit"));
    }
    output.persist_noclobber(target).map_err(|error| error.error)?;
    Ok(())
}

fn replace_file(target: &Path, content: &str, expected: Option<&[u8]>) -> io::Result<()> {
    let parent = target.parent().expect("file parent");
    fs::create_dir_all(parent)?;
    let permissions = match fs::metadata(&target) {
        Ok(metadata) => Some(metadata.permissions()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    // Replace the directory entry instead of mutating an inode shared by hard links.
    let mut file = {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(0o666))
                .tempfile_in(parent)?
        }
        #[cfg(not(unix))]
        tempfile::NamedTempFile::new_in(parent)?
    };
    file.write_all(content.as_bytes())?;
    if let Some(permissions) = permissions {
        file.as_file().set_permissions(permissions)?;
    }
    if let Some(expected) = expected {
        // Also catch external edits during preparation, although arbitrary external
        // writers are not coordinated by Lyra and can still race the final rename.
        match read_bytes(target) {
            Ok(current) if current.as_slice() == expected => {}
            Ok(_) => return Err(invalid("FILE_CHANGED: file changed during the edit. Read it again.")),
            Err(error) if error.kind() == io::ErrorKind::NotFound =>
                return Err(invalid("FILE_CHANGED: file disappeared during the edit. Read it again.")),
            Err(error) => return Err(error),
        }
        file.persist(target).map_err(|error| error.error)?;
    } else {
        // A file created by another process after the existence check must
        // never be silently overwritten by a create operation.
        file.persist_noclobber(target).map_err(|error| {
            if error.error.kind() == io::ErrorKind::AlreadyExists {
                invalid("FILE_CHANGED: a file appeared during creation. Read it before modifying.")
            } else { error.error }
        })?;
    }
    Ok(())
}

fn edited_content(source: &str, edits: Vec<Replacement>) -> io::Result<String> {
    if edits.is_empty() {
        return Err(reject_edit("EDIT_EMPTY", "Specify at least one replacement."));
    }
    let mut matches = Vec::with_capacity(edits.len());
    for Replacement { old, new } in edits {
        if old.is_empty() {
            return Err(reject_edit("EDIT_EMPTY", "oldText must not be empty."));
        }
        let uses_crlf = source.contains("\r\n") && !old.contains('\r');
        let old = if uses_crlf && !source.contains(&old) {
            old.replace('\n', "\r\n")
        } else {
            old
        };
        let new = if uses_crlf && !new.contains('\r') {
            new.replace('\n', "\r\n")
        } else {
            new
        };
        let start = source
            .find(&old)
            .ok_or_else(|| reject_edit("EDIT_NOT_FOUND", "oldText was not found. Read the current file again and regenerate the exact replacement."))?;
        if source[start + old.chars().next().expect("nonempty text").len_utf8()..].contains(&old) {
            return Err(reject_edit("EDIT_AMBIGUOUS", "oldText occurs more than once. Read the file and include unique surrounding context."));
        }
        matches.push((start, start + old.len(), new));
    }
    matches.sort_by_key(|(start, _, _)| *start);
    if matches.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err(reject_edit("EDIT_OVERLAP", "Replacements overlap. Generate non-overlapping edits against the current file."));
    }
    let mut result = source.to_owned();
    for (start, end, new) in matches.into_iter().rev() {
        result.replace_range(start..end, &new);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guarded_preflight_checks_before_payload_generation(){
        let d=tempfile::tempdir().unwrap();
        let path=d.path().canonicalize().unwrap();
        let root=crate::remote_fs::Root::capture(&path).unwrap();
        fs::write(path.join("a.txt"),"one\ntwo\n").unwrap();
        let mut v=FileVersions::default();
        let a=Path::new("a.txt");
        assert!(v.preflight_scoped(&root,a,"edit").unwrap_err().to_string().contains("READ_REQUIRED"));
        v.read_scoped(&root,r#"{"path":"a.txt","limit":1}"#).unwrap();
        v.preflight_scoped(&root,a,"edit").unwrap();
        assert!(v.preflight_scoped(&root,a,"replace").unwrap_err().to_string().contains("READ_REQUIRED"));
        v.read_scoped(&root,r#"{"path":"a.txt"}"#).unwrap();
        v.preflight_scoped(&root,a,"replace").unwrap();
        fs::write(path.join("a.txt"),"other\n").unwrap();
        assert!(v.preflight_scoped(&root,a,"edit").unwrap_err().to_string().contains("FILE_CHANGED"));
        assert!(v.preflight_scoped(&root,a,"create").is_err());
        v.preflight_scoped(&root,Path::new("new.txt"),"create").unwrap();
        assert!(!path.join("new.txt").exists());
    }
    #[test]
    fn scoped_read_accepts_larger_text_and_keeps_replacement_guard() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().canonicalize().unwrap();
        let root = crate::remote_fs::Root::capture(&path).unwrap();
        let source = "abcdef\n".repeat(14000);
        fs::write(path.join("a"), &source).unwrap();
        let mut v = FileVersions::default();
        let a = Path::new("a");
        let result = v.read_scoped(&root, r#"{"path":"a"}"#).unwrap();
        assert_eq!(result["text"].as_str(), Some(source.as_str()));
        v.preflight_scoped(&root, a, "replace").unwrap();
        let source = "abcdef\n".repeat(30000);
        fs::write(path.join("a"), &source).unwrap();
        let result = v.read_scoped(&root, r#"{"path":"a"}"#).unwrap();
        assert!(result["text"].as_str().unwrap().contains("[More text available: read with offset="));
        assert!(v.preflight_scoped(&root, a, "replace").is_err());
    }

    #[test]
    fn batch_pages_preserve_version_and_delivery_guards() {
        let temp=tempfile::tempdir().unwrap();
        let path=temp.path().canonicalize().unwrap();
        let root=crate::remote_fs::Root::capture(&path).unwrap();
        fs::write(path.join("small"),"one\ntwo\n").unwrap();
        fs::write(path.join("large"),"abcdef\n".repeat(3000)).unwrap();
        fs::write(path.join("escaped"),"\u{0001}\n".repeat(7000)).unwrap();
        fs::write(path.join("image"),b"\x89PNG\r\n\x1a\n").unwrap();
        let mut v=FileVersions::default();
        assert_eq!(v.read_scoped_batch_page(&root,r#"{"path":"small"}"#).unwrap()["text"],"one\ntwo\n");
        v.preflight_scoped(&root,Path::new("small"),"replace").unwrap();
        let page=v.read_scoped_batch_page(&root,r#"{"path":"large"}"#).unwrap();
        assert!(page["text"].as_str().unwrap().contains("[More text available:"));
        v.preflight_scoped(&root,Path::new("large"),"edit").unwrap();
        assert!(v.preflight_scoped(&root,Path::new("large"),"replace").is_err());
        assert!(scoped_read_result_too_large(&v.read_scoped_batch_page(&root,r#"{"path":"escaped"}"#).unwrap_err()));
        assert!(v.preflight_scoped(&root,Path::new("escaped"),"edit").is_err());
        assert!(v.read_scoped_batch_page(&root,r#"{"path":"image"}"#).is_err());
        assert!(v.read_scoped_batch_page(&root,r#"{"path":"small","for_delete":true}"#).is_err());
        assert!(v.read_scoped_batch_page(&root,r#"{"path":"../outside"}"#).is_err());
    }

    #[test]
    fn large_scoped_images_are_read_only_and_non_image_limit_is_unchanged() {
        let temp=tempfile::tempdir().unwrap();
        let path=temp.path().canonicalize().unwrap();
        let root=crate::remote_fs::Root::capture(&path).unwrap();
        let mut bytes=b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.resize(FILE_LIMIT+1,0);
        fs::write(path.join("frame.png"),&bytes).unwrap();
        fs::write(path.join("large.txt"),vec![b'a';FILE_LIMIT+1]).unwrap();
        let mut versions=FileVersions::default();
        let image=versions.read_scoped(&root,r#"{"path":"frame.png"}"#).unwrap();
        assert_eq!(image["mime"],"image/png");
        assert!(image["image"].as_str().unwrap().len()>FILE_LIMIT);
        assert!(versions.preflight_scoped(&root,Path::new("frame.png"),"replace").is_err());
        assert!(versions.read_scoped(&root,r#"{"path":"frame.png","for_delete":true}"#).is_err());
        let error=versions.read_scoped(&root,r#"{"path":"large.txt"}"#).unwrap_err();
        assert_eq!(recoverable_edit_code(&error),Some("FILE_TOO_LARGE"));
    }
    #[test]
    fn oversized_scoped_json_does_not_authorize_unseen_edits_and_can_retry() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().canonicalize().unwrap();
        let root = crate::remote_fs::Root::capture(&path).unwrap();
        let source = "\u{0001}\n".repeat(45000);
        fs::write(path.join("a"), &source).unwrap();
        let mut v = FileVersions::default();
        let a = Path::new("a");
        let error = v.read_scoped(&root, r#"{"path":"a"}"#).unwrap_err();
        assert!(scoped_read_result_too_large(&error));
        assert!(v.preflight_scoped(&root, a, "edit").unwrap_err().to_string().contains("READ_REQUIRED"));
        assert!(v.preflight_scoped(&root, a, "replace").is_err());
        let result = v.read_scoped(&root, r#"{"path":"a","offset":1,"limit":100}"#).unwrap();
        assert!(result["text"].as_str().unwrap().contains("offset=101"));
        v.preflight_scoped(&root, a, "edit").unwrap();
        assert!(v.preflight_scoped(&root, a, "replace").is_err());
        assert_eq!(fs::read_to_string(path.join("a")).unwrap(), source);
    }

    fn change(root: &Path, versions: &mut FileVersions, request: &str) -> io::Result<()> {
        mutate(root, &[], versions, request, |_| Ok(true), |_| {})
    }

    #[test]
    fn new_files_and_targeted_edits_work_without_a_predeclared_list() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut versions = FileVersions::default();
        change(root, &mut versions, r#"{"tool":"write","path":"src/new.txt","content":"first\r\nsecond\r\nthird\r\n"}"#).unwrap();
        change(root, &mut versions, r#"{"tool":"edit","path":"src/new.txt","edits":[{"oldText":"first\nsecond","newText":"one\ntwo"},{"oldText":"third","newText":"three"}]}"#).unwrap();
        assert_eq!(fs::read_to_string(root.join("src/new.txt")).unwrap(), "one\r\ntwo\r\nthree\r\n");
        assert!(change(root, &mut versions, r#"{"tool":"write","path":"../outside","content":"no"}"#).is_err());
    }

    #[test]
    fn mkdir_creates_nested_empty_directories_without_retaining_a_claim() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut versions = FileVersions::default();
        let released = std::cell::Cell::new(false);
        mutate(root, &[], &mut versions, r#"{"tool":"mkdir","path":"src/assets/empty"}"#,
            |_| Ok(true), |_| released.set(true)).unwrap();
        assert!(root.join("src/assets/empty").is_dir());
        assert!(released.get());
        mutate(root, &[], &mut versions, r#"{"tool":"mkdir","path":"src/assets/empty"}"#,
            |_| panic!("existing directory needs no claim"), |_| {}).unwrap();
        assert!(change(root, &mut versions, r#"{"tool":"mkdir","path":"../escape"}"#).is_err());
        fs::write(root.join("file"), "keep").unwrap();
        assert!(change(root, &mut versions, r#"{"tool":"mkdir","path":"file"}"#).is_err());
        assert_eq!(fs::read_to_string(root.join("file")).unwrap(), "keep");
    }

    #[cfg(unix)]
    #[test]
    fn mkdir_rejects_symlink_ancestors() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let outside = dir.path().join("outside");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        assert!(change(&root, &mut FileVersions::default(), r#"{"tool":"mkdir","path":"link/escape"}"#).is_err());
        assert!(!outside.join("escape").exists());
    }

    #[test]
    fn atomic_creation_never_overwrites_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.txt");
        fs::write(&path, "created elsewhere").unwrap();
        assert!(replace_file(&path, "new", None).unwrap_err().to_string().contains("FILE_CHANGED"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "created elsewhere");
        assert!(replace_file(&path, "new", Some(b"old")).unwrap_err().to_string().contains("FILE_CHANGED"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "created elsewhere");
    }

    #[test]
    fn guarded_delete_requires_current_read_and_never_removes_nonempty_directory(){
        let temp=tempfile::tempdir().unwrap();
        let path=temp.path().canonicalize().unwrap();
        let root=crate::remote_fs::Root::capture(&path).unwrap();
        fs::create_dir(path.join("folder")).unwrap();
        fs::write(path.join("folder/a"),"old").unwrap();
        let mut v=FileVersions::default();
        assert!(v.delete_scoped(&root,Path::new("folder/a"),false,||Ok(())).unwrap_err().to_string().contains("READ_REQUIRED"));
        v.read_scoped(&root,r#"{"path":"folder/a"}"#).unwrap();
        fs::write(path.join("folder/a"),"changed").unwrap();
        assert!(v.delete_scoped(&root,Path::new("folder/a"),false,||Ok(())).unwrap_err().to_string().contains("FILE_CHANGED"));
        assert!(v.delete_scoped(&root,Path::new("folder"),true,||Ok(())).is_err());
        assert_eq!(fs::read_to_string(path.join("folder/a")).unwrap(),"changed");
        v.read_scoped(&root,r#"{"path":"folder/a","for_delete":true}"#).unwrap();
        // A deletion-only observation cannot authorize a text replacement.
        v.seen.get_mut(&crate::path_key(&path.join("folder/a"))).unwrap().delete_only=true;
        assert!(v.preflight_scoped(&root,Path::new("folder/a"),"edit").is_err());
        v.delete_scoped(&root,Path::new("folder/a"),false,||Ok(())).unwrap();
        v.delete_scoped(&root,Path::new("folder"),true,||Ok(())).unwrap();
        assert!(!path.join("folder").exists());
        assert!(v.delete_scoped(&root,Path::new(".."),true,||Ok(())).is_err());
    }

    #[test]
    fn invalid_patch_is_recoverable_after_another_worker_changes_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("shared.txt"), "old").unwrap();
        let mut a = FileVersions::default();
        let mut b = FileVersions::default();
        b.read(root, r#"{"path":"shared.txt"}"#).unwrap();
        change(root, &mut b, r#"{"tool":"write","path":"shared.txt","content":"new from B"}"#).unwrap();
        a.read(root, r#"{"path":"shared.txt"}"#).unwrap();
        let error = change(root, &mut a, r#"{"tool":"edit","path":"shared.txt","edits":[{"oldText":"old","newText":"A"}]}"#).unwrap_err();
        assert_eq!(recoverable_edit_code(&error), Some("EDIT_NOT_FOUND"));
        assert_eq!(fs::read_to_string(root.join("shared.txt")).unwrap(), "new from B");
        a.read(root, r#"{"path":"shared.txt"}"#).unwrap();
        change(root, &mut a, r#"{"tool":"edit","path":"shared.txt","edits":[{"oldText":"new from B","newText":"new from B and A"}]}"#).unwrap();
        assert_eq!(fs::read_to_string(root.join("shared.txt")).unwrap(), "new from B and A");
        assert_eq!(recoverable_edit_code(&io::Error::other("EDIT_NOT_FOUND: unrelated error")), None);
    }

    #[test]
    fn stale_reader_cannot_overwrite_a_finished_writer() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("shared.txt"), "old").unwrap();
        let mut a = FileVersions::default();
        let mut b = FileVersions::default();
        let read = r#"{"path":"shared.txt"}"#;
        a.read(root, read).unwrap();
        b.read(root, read).unwrap();
        change(root, &mut b, r#"{"tool":"write","path":"shared.txt","content":"new from B"}"#).unwrap();
        let write = r#"{"tool":"write","path":"shared.txt","content":"A"}"#;
        assert!(change(root, &mut a, write).unwrap_err().to_string().contains("FILE_CHANGED"));
        assert!(change(root, &mut a, r#"{"tool":"edit","path":"shared.txt","edits":[{"oldText":"old","newText":"A"}]}"#).unwrap_err().to_string().contains("FILE_CHANGED"));
        assert_eq!(fs::read_to_string(root.join("shared.txt")).unwrap(), "new from B");
        assert!(a.unresolved_conflicts().unwrap().contains("FILE_CHANGED"));
        a.read(root, read).unwrap();
        change(root, &mut a, r#"{"tool":"edit","path":"shared.txt","edits":[{"oldText":"new from B","newText":"new from B and A"}]}"#).unwrap();
        assert_eq!(fs::read_to_string(root.join("shared.txt")).unwrap(), "new from B and A");
        assert!(a.unresolved_conflicts().is_none());
    }

    #[test]
    fn default_read_is_not_capped_by_line_count() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let source = "x\n".repeat(3000);
        fs::write(root.join("a"), &source).unwrap();
        let mut v = FileVersions::default();
        let whole = v.read(root, r#"{"path":"a"}"#).unwrap();
        assert_eq!(whole["text"].as_str(), Some(source.as_str()));
        let mut partial = FileVersions::default();
        let page = partial.read(root, r#"{"path":"a","limit":2000}"#).unwrap();
        assert!(page["text"].as_str().unwrap().ends_with("[More text available: read with offset=2001.]"));
        let large = "abcd\n".repeat(12000);
        fs::write(root.join("large"), large).unwrap();
        let page = v.read(root, r#"{"path":"large"}"#).unwrap();
        let text = page["text"].as_str().unwrap();
        assert!(text.contains("[More text available: read with offset=9831.]"));
        assert!(text.len() < READ_LIMIT + 128);
    }

    #[test]
    fn existing_file_requires_read_and_partial_read_cannot_replace() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("a"), "first\nsecond\n").unwrap();
        let mut v = FileVersions::default();
        let write = r#"{"tool":"write","path":"a","content":"replacement"}"#;
        assert!(change(root, &mut v, write).unwrap_err().to_string().contains("READ_REQUIRED"));
        v.read(root, r#"{"path":"a","limit":1}"#).unwrap();
        assert!(change(root, &mut v, write).unwrap_err().to_string().contains("READ_REQUIRED"));
        change(root, &mut v, r#"{"tool":"edit","path":"a","edits":[{"oldText":"first","newText":"changed"}]}"#).unwrap();
        assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "changed\nsecond\n");
        assert!(change(root, &mut v, write).is_err());
    }

    #[test]
    fn conflict_never_changes_file_and_failed_first_claim_is_released() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("a"), "old").unwrap();
        let mut v = FileVersions::default();
        v.read(root, r#"{"path":"a"}"#).unwrap();
        let request = r#"{"tool":"write","path":"a","content":"new"}"#;
        let denied = mutate(root, &[], &mut v, request, |_| Err(invalid("FILE_LOCKED")), |_| panic!("no claim"));
        assert!(denied.unwrap_err().to_string().contains("FILE_LOCKED"));
        fs::write(root.join("a"), "other").unwrap();
        let released = std::cell::Cell::new(false);
        assert!(mutate(root, &[], &mut v, request, |_| Ok(true), |_| released.set(true)).is_err());
        assert!(released.get());
        assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "other");
    }

    #[cfg(unix)]
    #[test]
    fn symlink_mutation_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir(&root).unwrap();
        let outside = dir.path().join("outside");
        fs::write(&outside, "old").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("alias")).unwrap();
        assert!(change(&root, &mut FileVersions::default(), r#"{"tool":"write","path":"alias","content":"new"}"#).is_err());
        assert_eq!(fs::read_to_string(outside).unwrap(), "old");
    }

    #[test]
    fn replacing_hard_link_does_not_mutate_other_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("original"), "old").unwrap();
        fs::hard_link(root.join("original"), root.join("alias")).unwrap();
        let mut v = FileVersions::default();
        v.read(root, r#"{"path":"alias"}"#).unwrap();
        change(root, &mut v, r#"{"tool":"write","path":"alias","content":"new"}"#).unwrap();
        assert_eq!(fs::read_to_string(root.join("original")).unwrap(), "old");
    }
}
