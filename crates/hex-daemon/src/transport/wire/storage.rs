//! Safe read-only storage telemetry (`GetStorageSummary`) and allowlisted cleanup (`CleanStorage`).
//! Uses `O_NOFOLLOW` + `fstatat(AT_SYMLINK_NOFOLLOW)`, pure-safe `/bin/ps` RSS (5s cache),
//! and never touches DB files, ledgers, active/latest snapshots, or user workspaces.

mod assets;

use super::*;
use nix::{
    dir::Dir,
    fcntl::{AtFlags, OFlag, openat},
    sys::stat::{Mode, SFlag, fstatat},
    unistd::{UnlinkatFlags, geteuid, unlinkat},
};
use std::{
    collections::BTreeSet,
    fs::File,
    os::unix::fs::MetadataExt,
    path::Path,
    process::Command,
    sync::Mutex,
    time::{Duration, Instant},
};

const MAX_DEPTH: usize = 16;
const MAX_ENTRIES: usize = 16_384;
const RSS_TTL: Duration = Duration::from_secs(5);
const DIR_FLAGS: OFlag = OFlag::from_bits_truncate(
    OFlag::O_RDONLY.bits()
        | OFlag::O_DIRECTORY.bits()
        | OFlag::O_NOFOLLOW.bits()
        | OFlag::O_NONBLOCK.bits()
        | OFlag::O_CLOEXEC.bits(),
);
static RSS_CACHE: Mutex<Option<(Instant, u64)>> = Mutex::new(None);
#[derive(Clone, Copy, Default)]
pub(super) struct Stat(pub(super) u64, pub(super) u32);
impl Stat {
    pub(super) fn add(&mut self, o: Self) {
        self.0 = self.0.saturating_add(o.0);
        self.1 = self.1.saturating_add(o.1);
    }
}
fn daemon_rss_bytes() -> u64 {
    let at = Instant::now();
    if let Ok(g) = RSS_CACHE.lock()
        && let Some((ts, c)) = *g
        && at.duration_since(ts) < RSS_TTL
    {
        return c;
    }
    let rss = Command::new("/bin/ps")
        .env_clear()
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map_or(0, |k| k.saturating_mul(1024));
    if let Ok(mut g) = RSS_CACHE.lock() {
        *g = Some((at, rss));
    }
    rss
}
pub(super) fn open_dir(parent: &File, name: &str) -> Option<File> {
    let f = File::from(openat(parent, name, DIR_FLAGS, Mode::empty()).ok()?);
    let m = f.metadata().ok()?;
    (m.is_dir() && m.uid() == geteuid().as_raw()).then_some(f)
}
fn open_root(path: &Path) -> Option<File> {
    let c = path.canonicalize().ok()?;
    let m = c.symlink_metadata().ok()?;
    (m.is_dir() && !m.file_type().is_symlink()).then(|| File::open(&c).ok())?
}
pub(super) fn list_names(dir: &File) -> Vec<String> {
    let Ok(mut r) = Dir::openat(dir, ".", DIR_FLAGS, Mode::empty()) else {
        return Vec::new();
    };
    let mut out: Vec<String> = r
        .iter()
        .flatten()
        .filter_map(|e| e.file_name().to_str().ok().map(str::to_owned))
        .filter(|n| !matches!(n.as_str(), "." | ".."))
        .collect();
    out.sort();
    out
}
pub(super) fn lstat(dir: &File, name: &str) -> Option<(SFlag, u64, u32, u64, i64)> {
    let st = fstatat(dir, name, AtFlags::AT_SYMLINK_NOFOLLOW).ok()?;
    let k = SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT;
    Some((
        k,
        st.st_size.max(0) as u64,
        st.st_uid,
        u64::from(st.st_nlink),
        st.st_mtime,
    ))
}

fn walk(
    dir: &File,
    depth: usize,
    visited: &mut usize,
    keep: Option<&BTreeSet<String>>,
    del: Option<bool>,
) -> (Stat, Stat) {
    if depth >= MAX_DEPTH || (del.is_none() && *visited >= MAX_ENTRIES) {
        return (Stat::default(), Stat::default());
    }
    let (uid, mut tot, mut rec) = (geteuid().as_raw(), Stat::default(), Stat::default());
    for name in list_names(dir) {
        if del.is_none() && *visited >= MAX_ENTRIES {
            break;
        }
        *visited += 1;
        let Some((kind, bytes, fuid, nlink, _)) = lstat(dir, &name) else {
            continue;
        };
        let prot = depth == 0 && keep.is_some_and(|s| s.contains(&name));
        if del.is_some() && (prot || fuid != uid) {
            continue;
        }
        let part = match kind {
            SFlag::S_IFREG
                if del.is_none()
                    || (nlink == 1
                        && unlinkat(dir, name.as_str(), UnlinkatFlags::NoRemoveDir).is_ok()) =>
            {
                Stat(bytes, 1)
            }
            SFlag::S_IFDIR => {
                let s = open_dir(dir, &name).map_or(Stat::default(), |sub| {
                    walk(&sub, depth + 1, visited, None, del.map(|_| true)).0
                });
                if del == Some(true) {
                    let _ = unlinkat(dir, name.as_str(), UnlinkatFlags::RemoveDir);
                }
                s
            }
            _ => continue,
        };
        tot.add(part);
        if !prot {
            rec.add(part);
        }
    }
    (tot, rec)
}

pub(super) fn walk_sub(
    r: &File,
    n: &str,
    keep: Option<&BTreeSet<String>>,
    del: Option<bool>,
) -> (Stat, Stat) {
    open_dir(r, n).map_or((Stat::default(), Stat::default()), |d| {
        walk(&d, 0, &mut 0, keep, del)
    })
}

fn protected_snapshots(run_root: &Path, root: &File) -> BTreeSet<String> {
    let mut keep: BTreeSet<String> = crate::upgrade::active_snapshot_dir(run_root)
        .into_iter()
        .collect();
    if let Some(fd) = open_dir(root, "snapshots") {
        let mut best: Option<(i64, String)> = None;
        for n in list_names(&fd) {
            if let Some((SFlag::S_IFDIR, _, _, _, mt)) = lstat(&fd, &n)
                && best.as_ref().is_none_or(|b| (mt, &n) > (b.0, &b.1))
            {
                best = Some((mt, n));
            }
        }
        keep.extend(best.map(|b| b.1));
    }
    keep
}
fn active_checkpoints(k: &Kernel, data_root: &Path) -> BTreeSet<String> {
    let mut keep = BTreeSet::new();
    if let Ok(scopes) = k.picked_scopes() {
        for id in scopes {
            if let Ok(ws) = k.directory(&id)
                && let Ok(repo) = crate::scm::ShadowCheckpointStore::repo_path(data_root, &ws)
                && let Some(n) = repo.file_name().and_then(|s| s.to_str())
            {
                keep.insert(n.to_owned());
            }
        }
    }
    keep
}
fn db_freelist_bytes(db: &Connection) -> Result<u64> {
    let page: i64 = db.query_row("PRAGMA page_size", [], |r| r.get(0))?;
    let free: i64 = db.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
    Ok((page.max(0) as u64).saturating_mul(free.max(0) as u64))
}
fn measure_db(run_root: &Path, data_root: &Path, root: &File) -> Stat {
    let db_dir = crate::upgrade::database_dir(run_root).ok();
    if db_dir.as_ref().is_none_or(|d| *d == data_root.join("db")) {
        return walk_sub(root, "db", None, None).0;
    }
    let Some(fd) = db_dir.as_deref().and_then(open_root) else {
        return Stat::default();
    };
    let mut acc = Stat::default();
    for base in ["main.sqlite", "telemetry.sqlite"] {
        for sfx in ["", "-wal", "-shm"] {
            if let Some((SFlag::S_IFREG, bytes, ..)) = lstat(&fd, &format!("{base}{sfx}")) {
                acc.add(Stat(bytes, 1));
            }
        }
    }
    acc
}

fn walk_logs(run: &Path, data: &Path, rfd: &File) -> Stat {
    let mut s = walk_sub(rfd, "logs", None, None).0;
    if run != data
        && let Some(fd) = open_root(run)
    {
        s.add(walk_sub(&fd, "logs", None, None).0);
    }
    s
}

impl Kernel {
    fn compute_storage_summary(&self) -> Result<StorageSummary> {
        let data = crate::upgrade::data_root(&self.store.root).to_path_buf();
        let rfd = open_root(&data).ok_or(Error::Denied)?;
        let db_s = measure_db(&self.store.root, &data, &rfd);
        let db_r = self.store.db.call(|db| db_freelist_bytes(db))?.min(db_s.0);
        let sp_s = walk_sub(&rfd, "spool", None, None).0;
        let ck_k = active_checkpoints(self, &data);
        let (ck_s, ck_r) = walk_sub(&rfd, "checkpoints", Some(&ck_k), None);
        let lg_s = walk_logs(&self.store.root, &data, &rfd);
        let lg_r = if lg_s.0 > 0 {
            self.logs
                .status()
                .map(|st| st.total_bytes.get())
                .unwrap_or(0)
                .min(lg_s.0)
        } else {
            0
        };
        let mut as_s = assets::walk_managed_assets(&rfd);
        as_s.add(walk_sub(&rfd, "assets", None, None).0);
        let as_r = assets::orphan_assets(self, &rfd, false)?.0;
        let sn_k = protected_snapshots(&self.store.root, &rfd);
        let (sn_s, sn_r) = walk_sub(&rfd, "snapshots", Some(&sn_k), None);
        let (mut tot, mut rec, mut buckets) = (0u64, 0u64, Vec::with_capacity(6));
        for (kind, s, r) in [
            (StorageBucketKind::Database, db_s, db_r),
            (StorageBucketKind::Spool, sp_s, sp_s.0),
            (StorageBucketKind::Checkpoints, ck_s, ck_r.0),
            (StorageBucketKind::DebugLogs, lg_s, lg_r),
            (StorageBucketKind::Assets, as_s, as_r),
            (StorageBucketKind::Snapshots, sn_s, sn_r.0),
        ] {
            let cl = r.min(s.0);
            tot = tot.saturating_add(s.0);
            rec = rec.saturating_add(cl);
            let (bytes, reclaimable_bytes) = (safe(s.0)?, safe(cl)?);
            buckets.push(StorageBucketUsage {
                kind,
                bytes,
                file_count: s.1,
                reclaimable_bytes,
            });
        }
        Ok(StorageSummary {
            total_bytes: safe(tot)?,
            reclaimable_bytes: safe(rec.min(tot))?,
            daemon_rss_bytes: safe(daemon_rss_bytes())?,
            buckets,
            collected_at_ms: now()?,
        })
    }

    pub(super) fn storage_summary(&self) -> Result<R> {
        let summary = self.compute_storage_summary()?;
        Ok(R::StorageSummary { summary })
    }
    pub(super) fn clean_storage(&self, targets: Vec<StorageCleanupTarget>) -> Result<A> {
        use StorageCleanupTarget as T;
        valid(!targets.is_empty() && targets.len() <= MAX_STORAGE_CLEANUP_TARGETS)?;
        let data = crate::upgrade::data_root(&self.store.root).to_path_buf();
        let rfd = open_root(&data).ok_or(Error::Denied)?;
        let (mut seen, mut labels, mut freed) = (BTreeSet::new(), Vec::new(), Stat::default());
        for t in targets {
            let tag = format!("{t:?}");
            if !seen.insert(tag.clone()) {
                continue;
            }
            labels.push(tag);
            freed.add(match t {
                T::SpoolCache => walk_sub(&rfd, "spool", None, Some(true)).1,
                T::OldSnapshots => {
                    let k = protected_snapshots(&self.store.root, &rfd);
                    walk_sub(&rfd, "snapshots", Some(&k), Some(true)).1
                }
                T::DebugLogs => {
                    let (b, n) = self.logs.clear_stats(None)?;
                    Stat(b, n)
                }
                T::OrphanAssets => assets::orphan_assets(self, &rfd, true)?,
                T::StaleCheckpoints => {
                    let k = active_checkpoints(self, &data);
                    walk_sub(&rfd, "checkpoints", Some(&k), Some(true)).1
                }
                T::IncrementalVacuum => Stat(self.run_vacuum()?, 0),
            });
        }
        let d = format!(
            "targets=[{}] freed={} removed={}",
            labels.join(","),
            freed.0,
            freed.1
        );
        self.store.db.write(move |db| {
            let (cat, sev) = (AuditEventCategory::StorageCleanup, NeedsYouSeverity::Info);
            audit::append(db, cat, sev, None, "Storage cleanup", &d, "cleaned").map(drop)
        })?;
        let summary = self.compute_storage_summary()?;
        Ok(A::StorageCleaned {
            freed_bytes: safe(freed.0)?,
            removed_files: freed.1,
            summary,
        })
    }

    fn run_vacuum(&self) -> Result<u64> {
        self.store.db.call(|db| {
            let mode: i64 = db.query_row("PRAGMA auto_vacuum", [], |r| r.get(0))?;
            let before = if mode == 2 {
                db_freelist_bytes(db)?
            } else {
                return Ok(0);
            };
            if before > 0 {
                let _ = db
                    .prepare("PRAGMA incremental_vacuum(64)")?
                    .query_map([], |_| Ok(()))?
                    .count();
            }
            Ok(before.saturating_sub(db_freelist_bytes(db)?))
        })
    }
}
