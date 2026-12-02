//! Shared version and size bound for ordered logical workspace messages.
use std::io;
use serde_json::Value;

pub const VERSION: u64 = 1;
// Even a 4 MiB text file with maximal JSON escaping fits in this envelope.
pub const MAX_FRAME: usize = 32 * 1024 * 1024;

pub fn encode_frame(message: &Value) -> io::Result<Vec<u8>> {
    let mut frame = serde_json::to_vec(message)?;
    frame.push(b'\n');
    if frame.len() > MAX_FRAME { return Err(io::Error::new(io::ErrorKind::InvalidInput, "Oversized Node frame")); }
    Ok(frame)
}

