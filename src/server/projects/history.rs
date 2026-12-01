//! Incremental history read checkpoints. The saved JSONL remains authoritative.
use std::{
    hash::{DefaultHasher, Hasher},
    io::{self, BufRead, Read},
};

// Use identical line boundaries for both fresh parsing and prefix validation.
// The digest is an in-memory cache fingerprint, not a security guarantee.
// Even atomic replacements can reuse the parser if their prefix is unchanged.
pub(super) fn verified_prefix(
    reader: &mut impl BufRead, length: u64, digest: u64,
) -> io::Result<Option<DefaultHasher>> {
    let mut prefix = reader.take(length);
    let mut hasher = DefaultHasher::new();
    let mut line = Vec::new();
    while prefix.read_until(b'\n', &mut line)? != 0 {
        if !line.ends_with(b"\n") { return Ok(None); }
        hasher.write(&line);
        line.clear();
    }
    Ok((prefix.limit() == 0 && hasher.finish() == digest).then_some(hasher))
}
