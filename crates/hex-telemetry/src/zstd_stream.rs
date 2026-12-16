//! Bounded streaming `zstd` decoder rejecting decompression bombs before OOM.

use core::fmt;
use std::io::{self, BufReader, Read};

/// Hard maximum decompressed upgrade archive size (`256 MiB`).
pub const MAX_UPGRADE_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum zstd window log (`2^26 == 64 MiB`) preventing oversized window allocations.
pub const DEFAULT_ZSTD_WINDOW_LOG_MAX: u32 = 26;

/// Error payload attached to [`io::ErrorKind::InvalidData`] when decompressed output exceeds its cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ZstdOutputLimitExceeded {
    pub max_output_bytes: u64,
    pub attempted_bytes: u64,
}

impl fmt::Display for ZstdOutputLimitExceeded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "zstd decompressed output exceeded hard limit of {} bytes (attempted >= {})",
            self.max_output_bytes, self.attempted_bytes
        )
    }
}

impl std::error::Error for ZstdOutputLimitExceeded {}

/// Streaming `zstd` reader enforcing a strict `max_output_bytes` ceiling with zero unbounded buffering.
pub struct BoundedZstdDecoder<R: Read> {
    inner: zstd::Decoder<'static, BufReader<R>>,
    max_output_bytes: u64,
    bytes_emitted: u64,
    exceeded: bool,
}

impl<R: Read> BoundedZstdDecoder<R> {
    /// Creates a bounded streaming `zstd` decoder capped at `max_output_bytes`.
    pub fn new(reader: R, max_output_bytes: u64) -> io::Result<Self> {
        let mut inner = zstd::Decoder::new(reader)?;
        inner.window_log_max(DEFAULT_ZSTD_WINDOW_LOG_MAX)?;
        Ok(Self {
            inner,
            max_output_bytes,
            bytes_emitted: 0,
            exceeded: false,
        })
    }

    /// Creates a bounded streaming decoder capped at [`MAX_UPGRADE_ARCHIVE_BYTES`] (`256 MiB`).
    pub fn for_upgrade_archive(reader: R) -> io::Result<Self> {
        Self::new(reader, MAX_UPGRADE_ARCHIVE_BYTES)
    }

    #[must_use]
    pub const fn max_output_bytes(&self) -> u64 {
        self.max_output_bytes
    }

    #[must_use]
    pub const fn bytes_emitted(&self) -> u64 {
        self.bytes_emitted
    }

    fn limit_error(&self) -> io::Error {
        io::Error::new(
            io::ErrorKind::InvalidData,
            ZstdOutputLimitExceeded {
                max_output_bytes: self.max_output_bytes,
                attempted_bytes: self.bytes_emitted.saturating_add(1),
            },
        )
    }
}

impl<R: Read> Read for BoundedZstdDecoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.exceeded {
            return Err(self.limit_error());
        }
        if buf.is_empty() {
            return Ok(0);
        }
        let remaining = self.max_output_bytes.saturating_sub(self.bytes_emitted);
        if remaining == 0 {
            let mut probe = [0u8; 1];
            if self.inner.read(&mut probe)? > 0 {
                self.exceeded = true;
                return Err(self.limit_error());
            }
            return Ok(0);
        }
        let max_take = usize::try_from(remaining)
            .unwrap_or(usize::MAX)
            .min(buf.len());
        let read_n = self.inner.read(&mut buf[..max_take])?;
        self.bytes_emitted = self.bytes_emitted.saturating_add(read_n as u64);
        Ok(read_n)
    }
}

/// Convenience helper decompressing a `zstd` stream into a `Vec<u8>` bounded by `max_output_bytes`.
pub fn decompress_zstd_bounded<R: Read>(reader: R, max_output_bytes: u64) -> io::Result<Vec<u8>> {
    let mut decoder = BoundedZstdDecoder::new(reader, max_output_bytes)?;
    let mut out = Vec::new();
    decoder.read_to_end(&mut out)?;
    Ok(out)
}
