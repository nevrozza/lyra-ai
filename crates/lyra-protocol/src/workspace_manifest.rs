//! Shared validation of the client-owned project manifest, without interpreting paths.
use std::{collections::HashSet, io};

pub use crate::client_link::Project as RemoteRoot;

pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn validate(roots: &[RemoteRoot]) -> io::Result<()> {
    if roots.len() > 64 {
        return Err(io::Error::other("Expected at most 64 authorized remote workspaces"));
    }
    let mut ids = HashSet::new();
    let mut paths = HashSet::new();
    for root in roots {
        if !valid_id(&root.id) || !ids.insert(&root.id)
            || root.name.trim().is_empty() || root.name.chars().count() > 120 || root.name.chars().any(char::is_control)
            || root.root.is_empty() || root.root.len() > 4096 || root.root.chars().any(char::is_control)
            || !paths.insert(&root.root) {
            return Err(io::Error::other("Invalid or duplicate remote workspace identity"));
        }
    }
    Ok(())
}

