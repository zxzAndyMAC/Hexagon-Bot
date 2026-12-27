//! Bounded `git cat-file --batch-check` / `--batch` pool (`<= 2` workers per repo).
//! Enforces `INV-P1-GIT-01` and `INV-P1-GIT-02` (fail-closed `killpg` on cancel/EOF/desync).

use super::{read_pipe_exact, read_pipe_line, reap_pgid, spawn_cat_file_child};
use crate::{Error, Result};
use hex_core::{HexignoreState, PrivacyShield, scm_worktree::validate_cat_file_spec};
use nix::unistd::Pid;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const MAX_WORKERS_PER_REPO: usize = 2;
pub const DEFAULT_IDLE_TTL: Duration = Duration::from_secs(30);
pub const DEFAULT_BATCH_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_CAT_FILE_BLOB_BYTES: usize = 2 * 1024 * 1024;
const MAX_HEADER_LINE_BYTES: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CatFilePoolStats {
    pub spawn_count: u64,
    pub reuse_count: u64,
    pub destroy_count: u64,
    pub reap_count: u64,
    pub active_workers: usize,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatFileMeta {
    pub oid: String,
    pub object_type: String,
    pub size: usize,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatFileBlob {
    pub oid: String,
    pub bytes: Vec<u8>,
}

struct BatchWorker {
    child: Child,
    group: Pid,
    stdin: ChildStdin,
    stdout: ChildStdout,
    buf: Vec<u8>,
    pos: usize,
    last_used: Instant,
}
impl Drop for BatchWorker {
    fn drop(&mut self) {
        reap_pgid(&mut self.child, self.group);
    }
}
impl BatchWorker {
    fn spawn(common_dir: &Path, flag: &str, now: Instant) -> Result<Self> {
        let (child, group, stdin, stdout) = spawn_cat_file_child(common_dir, flag)?;
        Ok(Self {
            child,
            group,
            stdin,
            stdout,
            buf: Vec::with_capacity(4096),
            pos: 0,
            last_used: now,
        })
    }

    fn read_header(
        &mut self,
        spec: &str,
        dl: Instant,
        cancel: Option<&AtomicBool>,
    ) -> Result<Option<CatFileMeta>> {
        self.stdin.write_all(spec.as_bytes())?;
        self.stdin.write_all(b"\n")?;
        self.stdin.flush()?;
        let line = read_pipe_line(
            &mut self.stdout,
            &mut self.buf,
            &mut self.pos,
            MAX_HEADER_LINE_BYTES,
            dl,
            cancel,
        )?;
        parse_header(&line)
    }

    fn read_exact(
        &mut self,
        len: usize,
        dl: Instant,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<u8>> {
        read_pipe_exact(
            &mut self.stdout,
            &mut self.buf,
            &mut self.pos,
            len,
            dl,
            cancel,
        )
    }
}

fn parse_header(line: &str) -> Result<Option<CatFileMeta>> {
    if line.ends_with(" missing") {
        return Ok(None);
    }
    let mut p = line.split(' ');
    let oid = p.next().ok_or(Error::Invalid)?;
    let kind = p.next().ok_or(Error::Invalid)?;
    let sz = p.next().ok_or(Error::Invalid)?;
    let hex_ok = matches!(oid.len(), 40 | 64) && oid.bytes().all(|b| b.is_ascii_hexdigit());
    if p.next().is_some() || !hex_ok {
        return Err(Error::Invalid);
    }
    let size = sz.parse().map_err(|_| Error::Invalid)?;
    Ok(Some(CatFileMeta {
        oid: oid.to_owned(),
        object_type: kind.to_owned(),
        size,
    }))
}

#[derive(Default)]
struct RepoSlot {
    check: Option<BatchWorker>,
    blob: Option<BatchWorker>,
}
impl RepoSlot {
    fn active(&self) -> usize {
        usize::from(self.check.is_some()) + usize::from(self.blob.is_some())
    }
    fn reap(&mut self, now: Instant, ttl: Duration) -> usize {
        let mut n = 0;
        for w in [&mut self.check, &mut self.blob] {
            if w.as_ref()
                .is_some_and(|b| now.saturating_duration_since(b.last_used) >= ttl)
            {
                *w = None;
                n += 1;
            }
        }
        n
    }
}

type BucketMap = HashMap<PathBuf, Arc<Mutex<RepoSlot>>>;

pub struct CatFileBatchPool {
    pub(crate) activity: std::sync::OnceLock<Arc<dyn Fn() + Send + Sync>>,
    buckets: Mutex<BucketMap>,
    idle_ttl: Duration,
    batch_timeout: Duration,
    spawn_count: AtomicU64,
    reuse_count: AtomicU64,
    destroy_count: AtomicU64,
    reap_count: AtomicU64,
}
impl Default for CatFileBatchPool {
    fn default() -> Self {
        Self::with_limits(DEFAULT_IDLE_TTL, DEFAULT_BATCH_TIMEOUT)
    }
}
impl CatFileBatchPool {
    #[must_use]
    pub fn with_limits(idle_ttl: Duration, batch_timeout: Duration) -> Self {
        Self {
            activity: Default::default(),
            buckets: Mutex::default(),
            idle_ttl,
            batch_timeout,
            spawn_count: AtomicU64::new(0),
            reuse_count: AtomicU64::new(0),
            destroy_count: AtomicU64::new(0),
            reap_count: AtomicU64::new(0),
        }
    }

    fn slot(&self, dir: &Path) -> Result<Arc<Mutex<RepoSlot>>> {
        let mut map = self.buckets.lock().map_err(|_| Error::Stopped)?;
        Ok(map.entry(dir.to_path_buf()).or_default().clone())
    }

    pub fn check_object(
        &self,
        dir: &Path,
        spec: &str,
        shield: &PrivacyShield,
        cancel: Option<&AtomicBool>,
    ) -> Result<Option<CatFileMeta>> {
        validate_spec(spec, shield, cancel)?;
        super::hooks::audit_git_dir_config(dir)?;
        self.reap_idle_at(Instant::now());
        let slot = self.slot(dir)?;
        let mut g = slot.lock().map_err(|_| Error::Stopped)?;
        let dl = Instant::now() + self.batch_timeout;
        self.run(&mut g.check, dir, "--batch-check", |w| {
            w.read_header(spec, dl, cancel)
        })
    }

    pub fn read_blob(
        &self,
        dir: &Path,
        spec: &str,
        shield: &PrivacyShield,
        cancel: Option<&AtomicBool>,
    ) -> Result<Option<CatFileBlob>> {
        validate_spec(spec, shield, cancel)?;
        super::hooks::audit_git_dir_config(dir)?;
        self.reap_idle_at(Instant::now());
        let slot = self.slot(dir)?;
        let mut g = slot.lock().map_err(|_| Error::Stopped)?;
        let dl = Instant::now() + self.batch_timeout;
        let Some(meta) = self.run(&mut g.check, dir, "--batch-check", |w| {
            w.read_header(spec, dl, cancel)
        })?
        else {
            return Ok(None);
        };
        if meta.object_type != "blob" || meta.size > MAX_CAT_FILE_BLOB_BYTES {
            return Err(Error::Denied);
        }
        self.run(&mut g.blob, dir, "--batch", |w| {
            let got = w.read_header(&meta.oid, dl, cancel)?.ok_or(Error::Eof)?;
            let bad = got.object_type != "blob"
                || got.size != meta.size
                || got.size > MAX_CAT_FILE_BLOB_BYTES;
            if bad {
                return Err(Error::Denied);
            }
            let mut bytes = w.read_exact(got.size + 1, dl, cancel)?;
            if bytes.pop() != Some(b'\n') {
                return Err(Error::Invalid);
            }
            Ok(CatFileBlob {
                oid: got.oid,
                bytes,
            })
        })
        .map(Some)
    }

    fn run<T>(
        &self,
        slot: &mut Option<BatchWorker>,
        dir: &Path,
        flag: &str,
        f: impl FnOnce(&mut BatchWorker) -> Result<T>,
    ) -> Result<T> {
        let mut w = if let Some(mut ex) = slot.take() {
            if ex.child.try_wait().ok().flatten().is_none() {
                self.reuse_count.fetch_add(1, Ordering::Relaxed);
                ex
            } else {
                self.destroy_count.fetch_add(1, Ordering::Relaxed);
                self.spawn_count.fetch_add(1, Ordering::Relaxed);
                BatchWorker::spawn(dir, flag, Instant::now())?
            }
        } else {
            self.spawn_count.fetch_add(1, Ordering::Relaxed);
            BatchWorker::spawn(dir, flag, Instant::now())?
        };
        match f(&mut w) {
            Ok(v) => {
                w.last_used = Instant::now();
                if let Some(notify) = self.activity.get() {
                    notify();
                }
                *slot = Some(w);
                Ok(v)
            }
            Err(e) => {
                self.destroy_count.fetch_add(1, Ordering::Relaxed);
                Err(e)
            }
        }
    }

    pub fn reap_idle_at(&self, now: Instant) -> usize {
        self.reap_idle_with_ttl(now, self.idle_ttl)
    }

    pub(crate) fn reap_idle_with_ttl(&self, now: Instant, ttl: Duration) -> usize {
        let Ok(mut map) = self.buckets.lock() else {
            return 0;
        };
        let mut total = 0;
        map.retain(|_, s| {
            let Ok(mut g) = s.lock() else { return false };
            total += g.reap(now, ttl);
            g.active() > 0
        });
        if total > 0 {
            map.shrink_to_fit();
            self.reap_count.fetch_add(total as u64, Ordering::Relaxed);
        }
        total
    }

    #[must_use]
    pub fn stats(&self) -> CatFilePoolStats {
        let active_workers = self.buckets.lock().map_or(0, |m| {
            m.values().map(|s| s.lock().map_or(0, |g| g.active())).sum()
        });
        CatFilePoolStats {
            spawn_count: self.spawn_count.load(Ordering::Relaxed),
            reuse_count: self.reuse_count.load(Ordering::Relaxed),
            destroy_count: self.destroy_count.load(Ordering::Relaxed),
            reap_count: self.reap_count.load(Ordering::Relaxed),
            active_workers,
        }
    }

    #[must_use]
    pub fn worker_pids(&self, dir: &Path) -> Vec<u32> {
        let Ok(m) = self.buckets.lock() else {
            return Vec::new();
        };
        let Some(s) = m.get(dir) else {
            return Vec::new();
        };
        let Ok(g) = s.lock() else {
            return Vec::new();
        };
        g.check
            .iter()
            .chain(g.blob.iter())
            .map(|w| w.child.id())
            .collect()
    }
}

fn validate_spec(spec: &str, shield: &PrivacyShield, cancel: Option<&AtomicBool>) -> Result<()> {
    if matches!(shield.state(), HexignoreState::Error { .. }) {
        return Err(Error::Denied);
    }
    validate_cat_file_spec(spec).map_err(|_| Error::Invalid)?;
    if let Some((_, rel)) = spec.split_once(':') {
        let bad = rel
            .split('/')
            .any(|s| s.eq_ignore_ascii_case(".git") || s.eq_ignore_ascii_case(".hexignore"));
        if bad || !shield.evaluate(rel, false).is_allowed() {
            return Err(Error::Denied);
        }
    }
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Err(Error::Stopped);
    }
    Ok(())
}
