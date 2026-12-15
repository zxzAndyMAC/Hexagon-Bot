//! Content-addressed large-output spool with fail-closed redaction and bounded quotas.
use crate::{Error, Result};
use hex_core::{SecretRedactor, condenser::*, sha256};
use nix::{
    dir::Dir,
    errno::Errno,
    fcntl::{AtFlags, OFlag, openat, renameat},
    sys::stat::{Mode, fstatat, mkdirat},
    unistd::{UnlinkatFlags, geteuid, unlinkat},
};
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::{Component, Path},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

pub const MAX_SPOOL_FILE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_SPOOL_FILES: usize = 512;
pub const MAX_SPOOL_TOTAL_BYTES: u64 = 128 * 1024 * 1024;
pub const SPOOL_TTL: Duration = Duration::from_secs(7 * 86_400);
pub const REDACTED_OMITTED_SUMMARY: &str = "[redacted: sensitive output omitted]";
const F: OFlag = OFlag::from_bits_truncate(
    OFlag::O_CLOEXEC.bits() | OFlag::O_NOFOLLOW.bits() | OFlag::O_NONBLOCK.bits(),
);
#[derive(Clone, Copy, Debug)]
pub struct SpoolPolicy {
    pub max_files: usize,
    pub max_total_bytes: u64,
    pub ttl: Duration,
}
impl Default for SpoolPolicy {
    fn default() -> Self {
        Self {
            max_files: MAX_SPOOL_FILES,
            max_total_bytes: MAX_SPOOL_TOTAL_BYTES,
            ttl: SPOOL_TTL,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpoolOutcome {
    Inline(String),
    Spooled {
        summary: SpoolSummary,
        sha256_hex: String,
        truncated: bool,
    },
    RedactedOmitted(String),
}
pub struct SpoolStore {
    dir: Arc<File>,
    policy: SpoolPolicy,
    lock: Mutex<()>,
}
impl SpoolStore {
    pub fn open(v2_root: &Path) -> Result<Self> {
        Self::open_with_policy(v2_root, SpoolPolicy::default())
    }
    pub fn open_with_policy(v2_root: &Path, policy: SpoolPolicy) -> Result<Self> {
        let mut parent = File::open("/")?;
        let canon = v2_root.canonicalize()?;
        for part in canon
            .strip_prefix("/")
            .map_err(|_| Error::Denied)?
            .components()
        {
            let Component::Normal(name) = part else {
                return Err(Error::Denied);
            };
            parent = open_dir(&parent, name)?;
        }
        check_dir(&parent, 0o022)?;
        let mk = mkdirat(&parent, "spool", Mode::S_IRWXU);
        if !matches!(mk, Ok(()) | Err(Errno::EEXIST)) {
            return Err(Error::Denied);
        }
        let dir = open_dir(&parent, "spool")?;
        check_dir(&dir, 0o077)?;
        let store = Self {
            dir: Arc::new(dir),
            policy,
            lock: Mutex::new(()),
        };
        store.cleanup(None, SystemTime::now(), true)?;
        Ok(store)
    }
    pub fn ingest(&self, raw: &str, redactor: &SecretRedactor) -> Result<SpoolOutcome> {
        self.ingest_at(raw, redactor, SystemTime::now())
    }
    pub fn ingest_at(
        &self,
        raw: &str,
        redactor: &SecretRedactor,
        now: SystemTime,
    ) -> Result<SpoolOutcome> {
        let owned;
        let safe = if redactor.inspect(raw).is_ok() {
            raw
        } else {
            owned = redactor.redact_for_diagnostic(raw);
            if redactor.inspect(&owned).is_err() {
                return Ok(SpoolOutcome::RedactedOmitted(
                    REDACTED_OMITTED_SUMMARY.into(),
                ));
            }
            owned.as_str()
        };
        if safe.len() <= SPOOL_THRESHOLD_BYTES {
            return Ok(SpoolOutcome::Inline(safe.to_owned()));
        }
        let truncated = safe.len() > MAX_SPOOL_FILE_BYTES;
        let payload = &safe[..safe.floor_char_boundary(safe.len().min(MAX_SPOOL_FILE_BYTES))];
        let sha256_hex = sha256(payload.as_bytes()).to_hex();
        let _guard = self.lock.lock().map_err(|_| Error::Stopped)?;
        self.write_object(&sha256_hex, payload.as_bytes(), now)?;
        Ok(match summarize_for_spool(payload, &sha256_hex[..16]) {
            SpoolDecision::Spooled(summary) => SpoolOutcome::Spooled {
                summary,
                sha256_hex,
                truncated,
            },
            SpoolDecision::Inline => SpoolOutcome::Inline(payload.to_owned()),
        })
    }

    pub fn read_object(&self, hash: &str) -> Result<Vec<u8>> {
        if !is_sha256(hash) {
            return Err(Error::Invalid);
        }
        let mut out = Vec::new();
        open_file(&self.dir, hash, OFlag::O_RDONLY, true)?
            .take(MAX_SPOOL_FILE_BYTES as u64 + 1)
            .read_to_end(&mut out)?;
        (out.len() <= MAX_SPOOL_FILE_BYTES && sha256(&out).to_hex() == hash)
            .then_some(out)
            .ok_or(Error::Denied)
    }
    fn write_object(&self, hash: &str, bytes: &[u8], now: SystemTime) -> Result<()> {
        let dir = self.dir.as_ref();
        match fstatat(dir, hash, AtFlags::AT_SYMLINK_NOFOLLOW) {
            Ok(_) => {
                let n = open_file(dir, hash, OFlag::O_RDONLY, true)?
                    .metadata()?
                    .len();
                return (n == bytes.len() as u64).then_some(()).ok_or(Error::Denied);
            }
            Err(Errno::ENOENT) => {}
            Err(_) => return Err(Error::Denied),
        }
        self.cleanup(Some(bytes.len() as u64), now, false)?;
        let part = format!(".part-{}", Uuid::now_v7());
        let mut f = open_file(
            dir,
            &part,
            OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_EXLOCK,
            true,
        )?;
        let wr = f.write_all(bytes).and_then(|()| f.sync_all());
        drop(f);
        let res = wr
            .map_err(Error::from)
            .and_then(|()| renameat(dir, part.as_str(), dir, hash).map_err(|_| Error::Denied));
        if res.is_err() {
            unlink_file(dir, &part);
        }
        res
    }
    fn cleanup(&self, incoming: Option<u64>, now: SystemTime, sweep_parts: bool) -> Result<()> {
        let dir = self.dir.as_ref();
        let mut listing = Dir::openat(dir, ".", F | OFlag::O_DIRECTORY, Mode::empty())
            .map_err(|_| Error::Denied)?;
        let (mut live, mut remove) = (Vec::new(), Vec::new());
        for item in listing.iter() {
            let entry = item.map_err(|_| Error::Denied)?;
            let Ok(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if sweep_parts && name.starts_with(".part-") {
                if open_file(dir, &name, OFlag::O_RDONLY | OFlag::O_EXLOCK, false).is_ok() {
                    remove.push(name);
                }
            } else if is_sha256(&name)
                && let Ok(st) = fstatat(dir, name.as_str(), AtFlags::AT_SYMLINK_NOFOLLOW)
            {
                let mtime = UNIX_EPOCH
                    + Duration::new(
                        st.st_mtime.max(0) as u64,
                        st.st_mtime_nsec.clamp(0, 999_999_999) as u32,
                    );
                if now.duration_since(mtime).is_ok_and(|a| a > self.policy.ttl) {
                    remove.push(name);
                } else if incoming.is_some() {
                    live.push((mtime, name, st.st_size.max(0) as u64));
                }
            }
        }
        for name in remove {
            unlink_file(dir, &name);
        }
        let Some(add) = incoming else { return Ok(()) };
        live.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let (mut n, mut total) = (live.len(), live.iter().map(|e| e.2).sum::<u64>());
        for (_, name, sz) in live {
            if n < self.policy.max_files && total.saturating_add(add) <= self.policy.max_total_bytes
            {
                break;
            }
            if unlink_file(dir, &name) {
                n = n.saturating_sub(1);
                total = total.saturating_sub(sz);
            }
        }
        Ok(())
    }
}
fn check_dir(dir: &File, forbidden_mode: u32) -> Result<()> {
    let m = dir.metadata()?;
    (m.is_dir() && m.uid() == geteuid().as_raw() && m.mode() & forbidden_mode == 0)
        .then_some(())
        .ok_or(Error::Denied)
}
fn open_dir<P: nix::NixPath + ?Sized>(dir: &File, name: &P) -> Result<File> {
    openat(dir, name, F | OFlag::O_DIRECTORY, Mode::empty())
        .map(File::from)
        .map_err(|_| Error::Denied)
}
fn unlink_file(dir: &File, name: &str) -> bool {
    unlinkat(dir, name, UnlinkatFlags::NoRemoveDir).is_ok()
}
fn open_file(dir: &File, name: &str, flags: OFlag, strict: bool) -> Result<File> {
    let f = openat(dir, name, F | flags, Mode::from_bits_truncate(0o600))
        .map(File::from)
        .map_err(|_| Error::Denied)?;
    let m = f.metadata()?;
    (m.is_file()
        && m.uid() == geteuid().as_raw()
        && (!strict || (m.mode() & 0o077 == 0 && m.nlink() == 1)))
        .then_some(f)
        .ok_or(Error::Denied)
}
fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
