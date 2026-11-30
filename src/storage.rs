//! Atomic JSON replacement shared by persistent settings and state stores.
use std::{fs, io, path::Path};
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
    if pretty {
        serde_json::to_writer_pretty(file.as_file(), value)
    } else {
        serde_json::to_writer(file.as_file(), value)
    }.map_err(io::Error::other)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(io::Error::other)?;
    Ok(())
}

// Read-only snapshots of an atomically replaced JSON file. Never use a cached
// snapshot as the base of a cross-process read/modify/write transaction.
pub(crate) struct JsonCache<T> {
    cached: std::sync::Mutex<Option<((u64, std::time::SystemTime), std::sync::Arc<T>)>>,
}

impl<T> Default for JsonCache<T> {
    fn default() -> Self { Self { cached: std::sync::Mutex::new(None) } }
}

impl<T> JsonCache<T> {
    pub(crate) fn read(&self, path: &Path, load: impl FnOnce() -> io::Result<T>) -> io::Result<std::sync::Arc<T>> {
        let stamp = || fs::metadata(path).ok().and_then(|m| Some((m.len(), m.modified().ok()?)));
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
