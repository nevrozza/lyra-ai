//! Atomic JSON replacement shared by persistent settings and state stores.
use std::{fs, io::{self, BufWriter, Write}, path::Path, time::SystemTime};
use serde::Serialize;

pub(crate) fn write_json(path: &Path, value: &(impl Serialize + ?Sized)) -> io::Result<()> {
    replace_json(path, value, false)
}

pub(crate) fn write_json_pretty(path: &Path, value: &(impl Serialize + ?Sized)) -> io::Result<()> {
    replace_json(path, value, true)
}

fn replace_json(path: &Path, value: &(impl Serialize + ?Sized), pretty: bool) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| io::Error::other("Missing JSON parent directory"))?;
    let parent = if parent.as_os_str().is_empty() { Path::new(".") } else { parent };
    fs::create_dir_all(parent)?;
    // A unique temporary file in the same directory permits atomic replacement.
    // The caller still owns validation, locking and publication of in-memory state.
    let file = tempfile::NamedTempFile::new_in(parent)?;
    {
        // serde emits many small writes, especially for large nested reports.
        let mut writer = BufWriter::with_capacity(64 * 1024, file.as_file());
        if pretty {
            serde_json::to_writer_pretty(&mut writer, value)
        } else {
            serde_json::to_writer(&mut writer, value)
        }.map_err(io::Error::other)?;
        writer.flush()?;
    }
    file.as_file().sync_all()?;
    file.persist(path).map_err(io::Error::other)?;
    Ok(())
}

// Best-effort read-cache fingerprint, not a content hash or authorization
// check. On Unix include file identity and change time to catch replacement.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileStamp {
    len: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl FileStamp {
    pub(crate) fn from_metadata(metadata: &fs::Metadata) -> Option<Self> {
        if !metadata.is_file() { return None; }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            len: metadata.len(),
            modified: metadata.modified().ok()?,
            created: metadata.created().ok(),
            #[cfg(unix)]
            identity: (metadata.dev(), metadata.ino(), metadata.ctime(), metadata.ctime_nsec()),
        })
    }

    pub(crate) fn read(path: &Path) -> Option<Self> {
        Self::from_metadata(&fs::metadata(path).ok()?)
    }
}

// Read-only snapshots of an atomically replaced JSON file. Never use a cached
// snapshot as the base of a cross-process read/modify/write transaction.
pub(crate) struct JsonCache<T> {
    cached: std::sync::Mutex<Option<(FileStamp, std::sync::Arc<T>)>>,
}

impl<T> Default for JsonCache<T> {
    fn default() -> Self { Self { cached: std::sync::Mutex::new(None) } }
}

impl<T> JsonCache<T> {
    pub(crate) fn read(&self, path: &Path, load: impl FnOnce() -> io::Result<T>) -> io::Result<std::sync::Arc<T>> {
        let stamp = || FileStamp::read(path);
        let mut cached = self.cached.lock().map_err(|error| io::Error::other(error.to_string()))?;
        let before = stamp();
        if let (Some(before), Some((old, value))) = (before, cached.as_ref()) {
            if before == *old { return Ok(value.clone()); }
        }
        let value = std::sync::Arc::new(load()?);
        // A concurrent replacement must not associate old bytes with a new stamp.
        *cached = before.filter(|old| Some(*old) == stamp()).map(|old| (old, value.clone()));
        Ok(value)
    }

    pub(crate) fn invalidate(&self) {
        if let Ok(mut cached) = self.cached.lock() { *cached = None; }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn replaces_json_and_preserves_requested_format() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("settings.json");
        write_json(&path, &json!({"old": true})).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"old\":true}");
        write_json_pretty(&path, &json!({"new": 42})).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains('\n'));
        assert_eq!(serde_json::from_str::<serde_json::Value>(&text).unwrap(), json!({"new": 42}));
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn serialization_failure_keeps_previous_file() {
        struct Broken;
        impl Serialize for Broken {
            fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("deliberate serialization failure"))
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        write_json(&path, &json!({"saved": true})).unwrap();
        let before = fs::read(&path).unwrap();
        assert!(write_json(&path, &Broken).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
