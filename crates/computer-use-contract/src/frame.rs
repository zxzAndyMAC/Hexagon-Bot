//! One UTF-8 JSON value per LF-delimited frame. Sizes include LF.
use std::io::{self, BufRead, Read, Write};

use serde_json::Value;

pub const REQUEST_BYTES: usize = 64 * 1024;
pub const RESPONSE_BYTES: usize = 2 * 1024 * 1024;

pub fn read_frame(reader: &mut impl BufRead, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut frame = Vec::new();
    reader.take(limit as u64).read_until(b'\n', &mut frame)?;
    if frame.is_empty() {
        return Ok(None);
    }
    // C01: close on a missing delimiter at EOF/the cap. A suffix must never
    // become a second request, and a sender need not finish an oversized line.
    if frame.pop() != Some(b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unterminated or oversized frame",
        ));
    }
    Ok(Some(frame))
}

pub fn write_frame(writer: &mut impl Write, message: &Value, limit: usize) -> io::Result<()> {
    let bytes = serde_json::to_vec(message)?;
    if bytes.len() >= limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversized message",
        ));
    }
    writer.write_all(&bytes)?;
    writer.write_all(b"\n")?;
    writer.flush()
}
