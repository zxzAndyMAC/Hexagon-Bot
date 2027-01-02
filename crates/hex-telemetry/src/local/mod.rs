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
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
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
    pub device: u64,
    pub inode: u64,
    pub size: u64,
    pub modified: SystemTime,
}
impl Stamp {
    fn read(m: &fs::Metadata) -> Result<Self> {
        #[cfg(unix)]
        let (device, inode) = {
            use std::os::unix::fs::MetadataExt;
            (m.dev(), m.ino())
        };
        #[cfg(not(unix))]
        let (device, inode) = (0, 0);
        Ok(Self {
            device,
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
    pub skipped: std::collections::HashSet<(Source, u64, u64)>,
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
const BLOCK: usize = 64 << 10;

fn open_input(path: &Path, cache: &Path) -> Result<(File, Stamp)> {
    if !watchable(path, cache)
        || !fs::symlink_metadata(path)?.is_file()
        || !watchable(
            &fs::canonicalize(path)?,
            &fs::canonicalize(cache).unwrap_or_else(|_| cache.to_owned()),
        )
    {
        return Err(Error::Excluded);
    }
    let file = File::open(path)?;
    let stamp = Stamp::read(&file.metadata()?)?;
    Ok((file, stamp))
}

/// Record the last complete row without parsing any pre-lease history.
pub fn watermark_cursor(path: &Path, cache: &Path) -> Result<Cursor> {
    let (mut file, stamp) = open_input(path, cache)?;
    let mut offset = stamp.size;
    if path.extension().is_some_and(|x| x == "jsonl") {
        let mut buf = vec![0; BLOCK];
        let floor = offset.saturating_sub(ROW_LIMIT as u64);
        while offset > floor {
            let n = (offset - floor).min(BLOCK as u64) as usize;
            offset -= n as u64;
            file.seek(SeekFrom::Start(offset))?;
            file.read_exact(&mut buf[..n])?;
            if let Some(pos) = buf[..n].iter().rposition(|&b| b == b'\n') {
                offset += pos as u64 + 1;
                break;
            }
        }
        if stamp.size - offset >= ROW_LIMIT as u64 {
            return Err(Error::Limit);
        }
    }
    let wal = if path.extension().is_some_and(|x| x == "db") {
        let mut name = path.as_os_str().to_owned();
        name.push("-wal");
        optional_stamp(Path::new(&name))?
    } else {
        None
    };
    let anchor = anchor(&mut file, offset)?;
    if optional_stamp(path)?.as_ref() != Some(&stamp) {
        return Err(Error::Changed);
    }
    Ok(Cursor {
        stamp,
        offset,
        anchor,
        wal,
    })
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
        self.scan_inner(source, path, cache, false)
    }

    /// Lease deltas cannot replay old JSONL rows on rotation or loss of the anchor.
    pub fn scan_delta(&mut self, source: Source, path: &Path, cache: &Path) -> Result<Vec<Change>> {
        self.scan_inner(source, path, cache, true)
    }

    fn scan_inner(
        &mut self,
        source: Source,
        path: &Path,
        cache: &Path,
        delta: bool,
    ) -> Result<Vec<Change>> {
        let (mut file, stamp) = open_input(path, cache)?;
        let db = path.extension().is_some_and(|x| x == "db");
        let compressed = path.extension().is_some_and(|x| x == "zst");
        let lines = path.extension().is_some_and(|x| x == "jsonl");
        let mut wal_name = path.as_os_str().to_owned();
        wal_name.push("-wal");
        let wal_path = Path::new(&wal_name);
        let wal = if db { optional_stamp(wal_path)? } else { None };
        let identity = |s: &Stamp| (source, s.device, s.inode);
        let mut old = self.cursor(source, path);
        if delta {
            if self.state.skipped.contains(&identity(&stamp)) {
                return Err(Error::Changed);
            }
            // A replacement keeps the path guard. Only a new path may inherit a moved cursor.
            if old.is_none() && stamp.inode != 0 {
                old = self.state.cursors.iter().find_map(|((src, _), c)| {
                    (*src == source && identity(&c.stamp) == identity(&stamp)).then_some(c)
                });
            }
        }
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
                && identity(&stamp) == identity(&c.stamp)
                && stamp.size >= c.stamp.size
                && (stamp.size > c.stamp.size || stamp.modified == c.stamp.modified)
                && c.offset <= stamp.size
                && anchor(&mut file, c.offset)? == c.anchor
            {
                start = c.offset
            } else if delta && lines {
                return Err(Error::Changed);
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
            sqlite_rows(source, &data, &overlay, &mut rows, false)?;
            if optional_stamp(wal_path)? != wal {
                return Err(Error::Changed);
            }
        } else if lines || compressed {
            let data;
            let mut reader: Box<dyn BufRead + '_> = if compressed {
                data = unpack(&bounded(&mut file, COMPRESSED_LIMIT)?)?;
                Box::new(data.as_slice())
            } else {
                Box::new(BufReader::with_capacity(
                    BLOCK,
                    (&mut file).take(EXPANDED_LIMIT),
                ))
            };
            let mut consumed = 0;
            let mut line = Vec::new();
            loop {
                line.clear();
                if (&mut reader)
                    .take(ROW_LIMIT as u64 + 1)
                    .read_until(b'\n', &mut line)?
                    == 0
                {
                    break;
                }
                if line.len() > ROW_LIMIT {
                    return Err(Error::Limit);
                }
                if !compressed && line.last() != Some(&b'\n') {
                    break;
                }
                if !line.iter().all(u8::is_ascii_whitespace) {
                    let v = serde_json::from_slice(&line).map_err(|_| Error::Format)?;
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

pub use format::{RateLimitsRecord, parse_codex_rate_limits};

fn safe_root(root: &Path, cache: &Path) -> Result<()> {
    if !root.is_absolute()
        || root.starts_with(cache)
        || root.components().any(|c| {
            matches!(c, std::path::Component::ParentDir) || c.as_os_str() == "antigravity-cache"
        })
    {
        return Err(Error::Excluded);
    }
    let mut path = std::path::PathBuf::new();
    for part in root.components() {
        path.push(part);
        if !fs::symlink_metadata(&path)?.is_dir() {
            return Err(Error::Excluded);
        }
    }
    Ok(())
}

fn quota_file(path: &Path, cache: &Path) -> Result<(File, Stamp)> {
    if !watchable(path, cache) {
        return Err(Error::Excluded);
    }
    safe_root(path.parent().ok_or(Error::Excluded)?, cache)?;
    let stamp = optional_stamp(path)?.ok_or(Error::Excluded)?;
    let file = File::open(path)?;
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&file.metadata()?) != 1 {
        return Err(Error::Excluded);
    }
    if Stamp::read(&file.metadata()?)? != stamp || optional_stamp(path)?.as_ref() != Some(&stamp) {
        return Err(Error::Changed);
    }
    Ok((file, stamp))
}

pub fn scan_codex_rate_limits_tail(root: &Path, cache: &Path) -> Result<Option<RateLimitsRecord>> {
    safe_root(root, cache)?;
    let mut dirs = vec![root.to_owned()];
    let mut newest = Vec::with_capacity(4);
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)?.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() && !path.starts_with(cache) && entry.file_name() != "antigravity-cache"
            {
                dirs.push(path);
            } else if kind.is_file()
                && path.extension().is_some_and(|s| s == "jsonl")
                && watchable(&path, cache)
                && let Ok(time) = entry.metadata().and_then(|m| m.modified())
            {
                newest.push((time, path));
                newest.sort_unstable_by(|a, b| b.cmp(a));
                newest.truncate(3);
            }
        }
    }
    for (_, path) in newest {
        let Ok((mut file, stamp)) = quota_file(&path, cache) else {
            continue;
        };
        let mut data = Vec::new();
        for limit in [64 << 10, 256 << 10] {
            let size = stamp.size.min(limit) as usize;
            let extra = size - data.len();
            data.resize(size, 0);
            data.rotate_right(extra);
            file.seek(SeekFrom::Start(stamp.size - size as u64))?;
            file.read_exact(&mut data[..extra])?;
            let mut lines = data.split(|b| *b == b'\n');
            if stamp.size > limit {
                let _ = lines.next();
            }
            if let Some(mut row) = lines
                .rev()
                .find_map(|line| parse_codex_rate_limits(std::str::from_utf8(line).ok()?))
            {
                if optional_stamp(&path)?.as_ref() != Some(&stamp) {
                    break;
                }
                if row.observed_ms.is_none() {
                    row.observed_ms = Some(modified_ms(&stamp)?);
                }
                return Ok(Some(row));
            }
            if stamp.size <= limit {
                break;
            }
        }
    }
    Ok(None)
}

fn modified_ms(stamp: &Stamp) -> Result<u64> {
    Ok(stamp
        .modified
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|_| Error::Format)?
        .as_millis() as u64)
}

/// The host opens the fixed cache path with O_NOFOLLOW before passing the descriptor.
pub fn status_line_cache(file: File) -> Result<(u64, serde_json::Value)> {
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > 64 << 10 {
        return Err(Error::Excluded);
    }
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
        return Err(Error::Excluded);
    }
    let stamp = Stamp::read(&meta)?;
    let data = bounded(&file, 64 << 10)?;
    if Stamp::read(&file.metadata()?)? != stamp {
        return Err(Error::Changed);
    }
    Ok((
        modified_ms(&stamp)?,
        serde_json::from_slice(&data).map_err(|_| Error::Format)?,
    ))
}

/// Local totals do not establish a subscription limit.
pub fn opencode_go_usage(root: &Path, cache: &Path) -> Result<u128> {
    safe_root(root, cache)?;
    let mut rows = Vec::new();
    for entry in fs::read_dir(root)?.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|s| s != "db") || !entry.file_type()?.is_file() {
            continue;
        }
        let (file, stamp) = quota_file(&path, cache)?;
        let data = bounded(file, 512 << 20)?;
        if optional_stamp(&path)?.as_ref() != Some(&stamp) {
            return Err(Error::Changed);
        }
        sqlite_rows(Source::OpenCode, &data, &[], &mut rows, true)?;
    }
    Ok(rows
        .into_iter()
        .collect::<HashMap<_, _>>()
        .values()
        .map(|c| c.total())
        .sum())
}

#[cfg(test)]
mod quota_tests {
    use super::*;

    #[test]
    fn tail_expands_once_skips_invalid_and_refuses_links() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let cache = root.join("cache");
        let file = root.join("session.jsonl");
        let good = r#"{"type":"event_msg","timestamp":"2026-01-01T00:00:00Z","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":10,"window_minutes":10080}}}}"#;
        let other = good.replace("\"primary\"", "\"limitId\":\"other\",\"primary\"");
        let scan = || scan_codex_rate_limits_tail(&root, &cache);
        fs::write(&file, format!("{good}\n{other}\n{}\n", "x".repeat(70_000)))?;
        assert_eq!(
            scan()?.ok_or(Error::Format)?.observed_ms,
            Some(1_767_225_600_000)
        );
        fs::write(&file, format!("{good}\n{}", "x".repeat(262_144)))?;
        fs::write(root.join("a.jsonl-wal"), good)?;
        fs::write(root.join("a.jsonl-shm"), good)?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("a.jsonl-wal"), root.join("alias.jsonl"))?;
        assert!(scan()?.is_none());
        fs::write(&file, good)?;
        let base = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
        File::options()
            .write(true)
            .open(&file)?
            .set_modified(base)?;
        for n in 1..=3 {
            let path = root.join(format!("older-name-{n}.jsonl"));
            fs::write(&path, &other)?;
            File::options()
                .write(true)
                .open(path)?
                .set_modified(base + std::time::Duration::from_secs(n))?;
        }
        assert!(scan()?.is_none());
        File::options()
            .write(true)
            .open(file)?
            .set_modified(base + std::time::Duration::from_secs(4))?;
        assert!(scan()?.is_some());
        Ok(())
    }
}
