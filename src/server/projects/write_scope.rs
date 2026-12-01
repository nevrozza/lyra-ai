//! Server-selected skill resource adapter; file operations live in lyra-workspace.
use std::{io, path::{Path, PathBuf}};

pub(in crate::server) use lyra_workspace::write_scope::{FileVersions, resolve};
#[cfg(unix)]
pub(in crate::server) use lyra_workspace::write_scope::mutate_scoped;

pub(in crate::server) fn mutate_with_skills(
    root: &Path,
    roots: &[PathBuf],
    skills: &[PathBuf],
    versions: &mut FileVersions,
    request: &str,
    claim: impl FnOnce(&Path) -> io::Result<bool>,
    release: impl FnOnce(&Path),
) -> io::Result<()> {
    lyra_workspace::write_scope::mutate_with_resolver(
        root, roots, |skill, source| crate::server::skills::resource_path(skills, skill, source),
        versions, request, claim, release,
    )
}

#[cfg(test)]
pub(super) fn mutate(
    root: &Path,
    roots: &[PathBuf],
    versions: &mut FileVersions,
    request: &str,
    claim: impl FnOnce(&Path) -> io::Result<bool>,
    release: impl FnOnce(&Path),
) -> io::Result<()> {
    mutate_with_skills(root, roots, &[], versions, request, claim, release)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn parallel_runs_keep_new_files_locked_and_reject_stale_reads_after_release() {
        use crate::run::{DelegationScope, Snapshot};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let state = std::cell::RefCell::new(Snapshot::new(None));
        let scope = |id| DelegationScope::Queued {
            session_id: id, parallel: true, context_tokens: None, max_tasks: 2, max_models: 1,
        };
        let a = state.borrow_mut().begin_delegation("local", scope(1)).unwrap();
        let b = state.borrow_mut().begin_delegation("local", scope(2)).unwrap();
        let mut va = FileVersions::default();
        let mut vb = FileVersions::default();
        let apply = |id, versions: &mut FileVersions, request: &str| {
            mutate(root, &[], versions, request,
                |path| state.borrow_mut().claim_file(id, path).map_err(io::Error::other),
                |path| { state.borrow_mut().release_file(id, path); })
        };
        let read = r#"{"path":"new.txt"}"#;
        apply(a, &mut va, r#"{"tool":"write","path":"new.txt","content":"first"}"#).unwrap();
        vb.read(root, read).unwrap();
        let b_write = r#"{"tool":"write","path":"new.txt","content":"second"}"#;
        assert!(apply(b, &mut vb, b_write).unwrap_err().to_string().contains("FILE_LOCKED"));
        apply(a, &mut va, r#"{"tool":"write","path":"new.txt","content":"first updated"}"#).unwrap();
        state.borrow_mut().finish_delegation(a, true);
        assert!(apply(b, &mut vb, b_write).unwrap_err().to_string().contains("FILE_CHANGED"));
        assert_eq!(fs::read_to_string(root.join("new.txt")).unwrap(), "first updated");
        vb.read(root, read).unwrap();
        apply(b, &mut vb, r#"{"tool":"edit","path":"new.txt","edits":[{"oldText":"first updated","newText":"first updated + second"}]}"#).unwrap();
        assert!(vb.unresolved_conflicts().is_none());
        assert_eq!(fs::read_to_string(root.join("new.txt")).unwrap(), "first updated + second");
    }

}

#[cfg(test)]
mod skill_resource_tests {
    use super::*;
    use std::fs;

    #[test]
    fn copies_selected_binary_asset_without_overwriting_or_escaping_project() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let package = temp.path().join("skills").join("canvas-design");
        fs::create_dir_all(package.join("fonts")).unwrap();
        fs::create_dir(&project).unwrap();
        let manifest = package.join("SKILL.md");
        fs::write(&manifest, "instructions").unwrap();
        let bytes = [0, 1, 0, 0, 128, 255, 0];
        fs::write(package.join("fonts/Test.ttf"), bytes).unwrap();
        let selected = [manifest];
        let mut versions = FileVersions::default();
        let request = r#"{"tool":"copy_skill_resource","skill":"canvas-design","source":"fonts/Test.ttf","path":"assets/Test.ttf"}"#;
        mutate_with_skills(&project, &[], &selected, &mut versions, request, |_| Ok(true), |_| {}).unwrap();
        let target = project.join("assets/Test.ttf");
        assert_eq!(fs::read(&target).unwrap(), bytes);
        assert!(mutate_with_skills(&project, &[], &selected, &mut versions, request, |_| Ok(true), |_| {}).is_err());
        assert_eq!(fs::read(&target).unwrap(), bytes);
        for request in [
            r#"{"tool":"copy_skill_resource","skill":"canvas-design","source":"../secret","path":"other.ttf"}"#,
            r#"{"tool":"copy_skill_resource","skill":"canvas-design","source":"fonts/Test.ttf","path":"../escape.ttf"}"#,
            r#"{"tool":"copy_skill_resource","skill":"not-selected","source":"fonts/Test.ttf","path":"other.ttf"}"#,
        ] {
            assert!(mutate_with_skills(&project, &[], &selected, &mut versions, request, |_| Ok(true), |_| {}).is_err());
        }
        assert!(!temp.path().join("escape.ttf").exists());
        assert!(!project.join("other.ttf").exists());
    }
}
