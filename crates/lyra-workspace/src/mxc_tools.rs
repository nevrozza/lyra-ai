//! Narrow host-side discovery. PATH is a hint, not a filesystem grant.
//! Never forward the original environment or a credential/cache directory.
use std::{path::{Path, PathBuf}, ffi::OsStr};

#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct Toolchain {
    root: PathBuf,
    bin: PathBuf,
    java: bool,
}

fn inside(path: &Path, root: &Path) -> bool {
    path != root && crate::path_key(path).starts_with(crate::path_key(root))
}
fn overlaps(a: &Path, b: &Path) -> bool {
    crate::paths_overlap(&crate::path_key(a), &crate::path_key(b))
}
fn env_dir(name: &str) -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os(name)?);
    if !path.is_absolute() { return None; }
    path.canonicalize().ok().filter(|p| p.is_dir() && p.parent().is_some())
}

fn detect(bin: &Path) -> Option<(PathBuf, bool)> {
    let has = |name| bin.join(name).is_file();
    let parent = bin.parent()?;
    let java = has("java.exe") && has("javac.exe") && parent.join("release").is_file();
    let rust = has("cargo.exe") && has("rustc.exe") && parent.join("lib/rustlib").is_dir();
    let gradle = has("gradle.bat") && parent.join("lib").is_dir();
    if java || rust || gradle { return Some((parent.to_owned(), java)); }
    let node = has("node.exe") && has("npm.cmd");
    let python = has("python.exe") && bin.join("Lib").is_dir();
    if node || python { return Some((bin.to_owned(), false)); }
    let godot = has("godot.exe") || has("godot_console.exe") ||
        std::fs::read_dir(bin).ok().into_iter().flatten().take(128).filter_map(Result::ok)
            .any(|e| {
                let name = e.file_name().to_string_lossy().to_ascii_lowercase();
                e.file_type().is_ok_and(|t|t.is_file()) && name.starts_with("godot_v") && name.ends_with(".exe")
            });
    if godot { Some((bin.to_owned(), false)) } else { None }
}

fn add(out: &mut Vec<Toolchain>, hint: &Path, bases: &[PathBuf], explicit: &[PathBuf], protected: &[PathBuf]) {
    if out.len() >= 24 || !hint.is_absolute() { return; }
    let Ok(bin) = hint.canonicalize() else { return };
    // Only inspect recognized installation scopes, not arbitrary PATH entries.
    if !bases.iter().any(|b| inside(&bin,b)) && !explicit.iter().any(|b| &bin==b || inside(&bin,b)) { return; }
    let Some((root, java)) = detect(&bin) else { return };
    let Ok(root) = root.canonicalize() else { return };
    if !bases.iter().any(|b| inside(&root,b)) && !explicit.contains(&root) { return; }
    if protected.iter().any(|p|overlaps(&root,p)) || out.iter().any(|t|overlaps(&root,&t.root)) { return; }
    out.push(Toolchain { root, bin, java });
}

pub(crate) fn discover(protected: &[PathBuf]) -> Vec<Toolchain> {
    let mut bases = ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
        .into_iter().filter_map(env_dir).collect::<Vec<_>>();
    let home=env_dir("USERPROFILE");
    let local=env_dir("LOCALAPPDATA");
    if let Some(p) = local.as_ref().and_then(|p|p.join("Programs").canonicalize().ok()) { bases.push(p); }
    // Grant only installed Rust toolchains, never .cargo or the whole .rustup home.
    if let Some(p)=env_dir("RUSTUP_HOME").or_else(||home.as_ref().and_then(|p|p.join(".rustup").canonicalize().ok()))
        .and_then(|p|p.join("toolchains").canonicalize().ok()) { bases.push(p); }
    let mut forbidden=protected.to_vec();
    // Reject broad profile grants, including explicitly selected ancestor paths.
    // Narrow standard installations below these bases are allowed.
    let broad = home.into_iter().chain(local).chain(bases.iter().cloned())
        .chain(["APPDATA","ProgramData","SystemRoot"].into_iter().filter_map(env_dir))
        .collect::<Vec<_>>();
    let explicit = std::env::var_os("LYRA_MXC_TOOLCHAIN_ROOTS").into_iter()
        .flat_map(|v|std::env::split_paths(&v).collect::<Vec<_>>()).take(24)
        .filter(|p|p.is_absolute()).filter_map(|p|p.canonicalize().ok())
        .filter(|p|p.is_dir() && p.parent().is_some()
            && !broad.iter().any(|b|crate::path_key(b).starts_with(crate::path_key(p)))
            && !protected.iter().any(|b|overlaps(p,b)))
        .collect::<Vec<_>>();
    // Never use arbitrary user profile subfolders as automatic discovery bases.
    if let Some(p)=env_dir("SystemRoot"){forbidden.push(p);}
    let mut out=Vec::new();
    if let Some(p)=env_dir("JAVA_HOME"){add(&mut out,&p.join("bin"),&bases,&explicit,&forbidden);}
    for base in &explicit {
        for p in [base.clone(),base.join("bin")] { add(&mut out,&p,&bases,&explicit,&forbidden); }
    }
    // PATH order is preserved for recognized installed tools. Ignore WindowsApps
    // shims, project-local executables, generic profile/Downloads directories.
    if let Some(path)=std::env::var_os("PATH"){
        for p in std::env::split_paths(&path).take(256){add(&mut out,&p,&bases,&explicit,&forbidden);}
    }
    for base in &bases {
        // Common install paths, including tools missing from PATH.
        for p in [base.join("nodejs"),base.join("Godot")] {add(&mut out,&p,&bases,&explicit,&forbidden);}
        for parent in [base.clone(),base.join("Python"),base.join("Java"),base.join("Eclipse Adoptium"),base.join("Microsoft"),base.join("Amazon Corretto"),base.join("Gradle")]{
            let Ok(entries)=std::fs::read_dir(parent) else {continue};
            let mut candidates=entries.take(128).filter_map(Result::ok)
                .filter(|e|e.file_type().is_ok_and(|t|t.is_dir())).map(|e|e.path()).collect::<Vec<_>>();
            // Prefer a stable Rust toolchain, then deterministic version order.
            candidates.sort_by_key(|p|(!p.file_name().and_then(OsStr::to_str).is_some_and(|s|s.starts_with("stable-")),std::cmp::Reverse(p.clone())));
            for p in candidates {
                for hint in [p.clone(),p.join("bin")] {add(&mut out,&hint,&bases,&explicit,&forbidden);}
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn path_hint_cannot_grant_parent_or_private_state() {
        let t=tempfile::tempdir().unwrap();
        let base=t.path().join("Programs");
        let node=base.join("nodejs");
        let project=t.path().join("project");
        for p in [&node,&project]{std::fs::create_dir_all(p).unwrap();for name in ["node.exe","npm.cmd"]{std::fs::write(p.join(name),b"").unwrap();}}
        let base=base.canonicalize().unwrap();
        let node=node.canonicalize().unwrap();
        let project=project.canonicalize().unwrap();
        let mut out=Vec::new();
        add(&mut out,&project,std::slice::from_ref(&base),&[],&[]);
        assert!(out.is_empty());
        add(&mut out,&node,std::slice::from_ref(&base),&[],std::slice::from_ref(&node));
        assert!(out.is_empty());
        add(&mut out,&node,&[base],&[],&[]);
        assert_eq!(out.len(),1);
        assert_eq!(out[0].root,node);
    }
}
