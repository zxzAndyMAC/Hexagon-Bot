//! Import only paths authorized by the host. There is deliberately no account
//! parameter, login state, online probe or export of raw paths, IDs or content.
mod format;
/// Uncached input, exclusive cache buckets, output including reasoning.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counts {
    pub input: u64,
    pub output: u64,
    pub read: u64,
    pub write: u64,
    pub reasoning: u64,
}
impl Counts {
    pub fn inclusive(input: u64, read: u64, output: u64, reasoning: u64) -> Option<Self> {
        if read > input || reasoning > output {
            return None;
        }
        let buckets = hex_core::TokenCounts {
            input: Some(input),
            output: Some(output),
            reasoning: Some(reasoning),
            cache_read: Some(read),
            cache_read_included_in_input: true,
            reasoning_included_in_output: true,
            ..Default::default()
        }
        .normalize();
        Some(Self {
            input: buckets.uncached_input?,
            output,
            read,
            write: 0,
            reasoning,
        })
    }
    pub fn total(self) -> u128 {
        [self.input, self.output, self.read, self.write]
            .into_iter()
            .map(u128::from)
            .sum()
    }
}

use format::{parse, sqlite_rows};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    time::SystemTime,
};
pub const COMPRESSED_LIMIT: u64 = 32 << 20;
pub const EXPANDED_LIMIT: u64 = 64 << 20;
const FRAME_LIMIT: usize = 4096;
const ROW_LIMIT: usize = 8 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    Claude,
    Codex,
    Gemini,
    OpenCode,
    Antigravity,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Io,
    Format,
    Limit,
    Changed,
    Excluded,
}
impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Io
    }
}
type Result<T> = std::result::Result<T, Error>;
pub type DigestId = [u8; 32];
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub measurement_source: hex_core::MeasurementSource,
    pub host: u64,
    pub source: Source,
    pub sample: DigestId,
    pub counts: Counts,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub entry: Entry,
    pub previous: Option<Counts>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp {
    pub inode: u64,
    pub size: u64,
    pub modified: SystemTime,
}
impl Stamp {
    fn read(m: &fs::Metadata) -> Result<Self> {
        #[cfg(unix)]
        let inode = std::os::unix::fs::MetadataExt::ino(m);
        #[cfg(not(unix))]
        let inode = 0;
        Ok(Self {
            inode,
            size: m.len(),
            modified: m.modified()?,
        })
    }
}
#[derive(Clone, Debug)]
pub struct Cursor {
    pub stamp: Stamp,
    pub offset: u64,
    pub anchor: DigestId,
    pub wal: Option<Stamp>,
}
#[derive(Clone, Default)]
pub struct Checkpoint {
    pub cursors: HashMap<(Source, DigestId), Cursor>,
    pub seen: HashMap<(Source, DigestId), Counts>,
    pub host: u64,
}
pub struct Scanner {
    state: Checkpoint,
}
fn hash(bytes: &[u8]) -> DigestId {
    Sha256::digest(bytes).into()
}
fn key(path: &Path) -> DigestId {
    hash(path.as_os_str().as_encoded_bytes())
}
pub fn watchable(path: &Path, cache: &Path) -> bool {
    !path.starts_with(cache)
        && !path.components().any(|p| {
            matches!(p, std::path::Component::ParentDir) || p.as_os_str() == "antigravity-cache"
        })
        && path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
            !n.ends_with("-wal")
                && !n.ends_with("-shm")
                && [".jsonl", ".jsonl.zst", ".json", ".db"]
                    .iter()
                    .any(|suffix| n.ends_with(suffix))
        })
}
fn bounded(reader: impl Read, limit: u64) -> Result<Vec<u8>> {
    let mut data = vec![];
    reader.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(Error::Limit);
    }
    Ok(data)
}
pub fn unpack(data: &[u8]) -> Result<Vec<u8>> {
    if data.len() as u64 > COMPRESSED_LIMIT {
        return Err(Error::Limit);
    }
    let mut rest = data;
    let mut frames = 0;
    while !rest.is_empty() {
        frames += 1;
        if frames > FRAME_LIMIT {
            return Err(Error::Limit);
        }
        let n = zstd::zstd_safe::find_frame_compressed_size(rest).map_err(|_| Error::Format)?;
        if n == 0 {
            return Err(Error::Format);
        }
        rest = rest.get(n..).ok_or(Error::Format)?;
    }
    let mut decoder = zstd::Decoder::new(data)?;
    decoder.window_log_max(26)?;
    bounded(decoder, EXPANDED_LIMIT)
}
fn anchor(file: &mut File, end: u64) -> Result<DigestId> {
    let n = end.min(1024);
    file.seek(SeekFrom::Start(end - n))?;
    let mut buf = vec![0; n as usize];
    file.read_exact(&mut buf)?;
    Ok(hash(&buf))
}
fn optional_stamp(path: &Path) -> Result<Option<Stamp>> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(Some(Stamp::read(&m)?)),
        Ok(_) => Err(Error::Excluded),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
impl Scanner {
    pub fn new(host: u64) -> Self {
        Self {
            state: Checkpoint {
                host,
                ..Checkpoint::default()
            },
        }
    }
    pub fn checkpoint(&self) -> Checkpoint {
        self.state.clone()
    }
    pub fn restore(state: Checkpoint) -> Self {
        Self { state }
    }
    pub fn cursor(&self, source: Source, path: &Path) -> Option<&Cursor> {
        self.state.cursors.get(&(source, key(path)))
    }
    pub fn unattributed(&self) -> u128 {
        self.state.seen.values().map(|n| n.total()).sum()
    }

    /// Caller supplies a canonical, allowlisted regular file and cache root.
    /// Commit the returned replacements with the checkpoint, or discard both.
    pub fn scan(&mut self, source: Source, path: &Path, cache: &Path) -> Result<Vec<Change>> {
        if !watchable(path, cache)
            || !fs::symlink_metadata(path)?.is_file()
            || !watchable(
                &fs::canonicalize(path)?,
                &fs::canonicalize(cache).unwrap_or_else(|_| cache.to_owned()),
            )
        {
            return Err(Error::Excluded);
        }
        let mut file = File::open(path)?;
        let stamp = Stamp::read(&file.metadata()?)?;
        let db = path.extension().is_some_and(|x| x == "db");
        let compressed = path.extension().is_some_and(|x| x == "zst");
        let lines = path.extension().is_some_and(|x| x == "jsonl");
        let mut wal_name = path.as_os_str().to_owned();
        wal_name.push("-wal");
        let wal_path = Path::new(&wal_name);
        let wal = if db { optional_stamp(wal_path)? } else { None };
        let old = self.cursor(source, path);
        let mut start = 0;
        if let Some(c) = old {
            if c.stamp == stamp
                && c.wal == wal
                && (!lines || c.offset == stamp.size)
                && anchor(&mut file, c.offset)? == c.anchor
            {
                return Ok(vec![]);
            }
            if lines
                && stamp.inode == c.stamp.inode
                && stamp.size >= c.stamp.size
                && (stamp.size > c.stamp.size || stamp.modified == c.stamp.modified)
                && c.offset <= stamp.size
                && anchor(&mut file, c.offset)? == c.anchor
            {
                start = c.offset
            }
        }
        file.seek(SeekFrom::Start(start))?;
        let mut rows = Vec::new();
        let mut end = stamp.size;
        if db {
            let data = bounded(&mut file, 512 << 20)?;
            let overlay = if wal.is_some() {
                bounded(File::open(wal_path)?, 128 << 20)?
            } else {
                vec![]
            };
            sqlite_rows(source, &data, &overlay, &mut rows)?;
            if optional_stamp(wal_path)? != wal {
                return Err(Error::Changed);
            }
        } else if lines || compressed {
            let data = if compressed {
                unpack(&bounded(&mut file, COMPRESSED_LIMIT)?)?
            } else {
                let mut buf = Vec::new();
                (&mut file).take(EXPANDED_LIMIT).read_to_end(&mut buf)?;
                buf
            };
            let mut consumed = 0;
            for line in data.split_inclusive(|b| *b == b'\n') {
                if line.len() > ROW_LIMIT {
                    return Err(Error::Limit);
                }
                if !compressed && line.last() != Some(&b'\n') {
                    break;
                }
                if !line.iter().all(u8::is_ascii_whitespace) {
                    let v = serde_json::from_slice(line).map_err(|_| Error::Format)?;
                    if let Some(row) = parse(source, &v)? {
                        rows.push(row)
                    }
                }
                consumed += line.len() as u64;
            }
            if lines {
                end = start + consumed
            }
        } else {
            let bytes = bounded(&mut file, EXPANDED_LIMIT)?;
            let v: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| Error::Format)?;
            if source == Source::Gemini {
                for msg in v["messages"].as_array().ok_or(Error::Format)? {
                    if let Some(row) = parse(source, msg)? {
                        rows.push(row)
                    }
                }
            } else if let Some(row) = parse(source, &v)? {
                rows.push(row)
            }
        }
        let anchor = anchor(&mut file, end)?;
        if optional_stamp(path)?.as_ref() != Some(&stamp) {
            return Err(Error::Changed);
        }
        let mut changes = vec![];
        // v1 and v2 may coexist after migration. Keep the last revision of each row.
        for (sample, counts) in rows
            .into_iter()
            .collect::<std::collections::BTreeMap<_, _>>()
        {
            let previous = self.state.seen.insert((source, sample), counts);
            if previous != Some(counts) {
                changes.push(Change {
                    entry: Entry {
                        measurement_source: hex_core::MeasurementSource::ObservedLocal,
                        host: self.state.host,
                        source,
                        sample,
                        counts,
                    },
                    previous,
                })
            }
        }
        self.state.cursors.insert(
            (source, key(path)),
            Cursor {
                stamp,
                offset: end,
                anchor,
                wal,
            },
        );
        Ok(changes)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}
