//! Bounded two-level stat-fingerprint cache for workspace instructions with racy-git guard.
use super::instructions::INSTRUCTION_CANDIDATES;
use super::*;
use nix::libc::{dev_t, ino_t, mode_t, nlink_t, off_t};
use std::{
    collections::HashMap,
    hash::Hash,
    sync::{
        Arc, OnceLock, RwLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::UNIX_EPOCH,
};

const MAX_HINTS: usize = 512;
const MAX_POLICIES: usize = 64;
const RACY_NS: i128 = 20_000_000;
const CANDIDATES: usize = INSTRUCTION_CANDIDATES.len();
type FileStamp = ((dev_t, ino_t, mode_t, nlink_t, off_t), (i64, i64, i64, i64));
pub(super) type PolicyStamps = (Option<FileStamp>, [Option<FileStamp>; CANDIDATES]);
type SessionKey = (PathBuf, u64, SessionId);
type PolicyKey = (PathBuf, u64, WorkspaceScopeId, String, String);
type EpochMap = HashMap<usize, (Weak<context::TurnHost>, u64)>;
type SessionHint = (WorkspaceScopeId, String, PathBuf, String, u64);
type Cached = (PolicyStamps, SystemTime, u64, Option<Arc<str>>, u64);
pub(in crate::transport::wire) type FastHit = (
    WorkspaceScopeId,
    String,
    PathBuf,
    String,
    u64,
    Option<Arc<str>>,
);

#[derive(Default)]
struct State {
    hints: HashMap<SessionKey, SessionHint>,
    policies: HashMap<PolicyKey, Cached>,
}

static NEXT_EPOCH: AtomicU64 = AtomicU64::new(1);
static NEXT_SEQ: AtomicU64 = AtomicU64::new(1);
static EPOCHS: OnceLock<RwLock<EpochMap>> = OnceLock::new();
static CACHE: OnceLock<RwLock<State>> = OnceLock::new();

pub(in crate::transport::wire) enum FastSessionInstructions {
    Hit(FastHit),
    Denied,
    Miss,
}

fn live_epoch(m: &EpochMap, ptr: usize) -> Option<u64> {
    let (w, ep) = m.get(&ptr)?;
    (w.strong_count() > 0 && Weak::as_ptr(w) as usize == ptr).then_some(*ep)
}
fn daemon_epoch(k: &Kernel) -> u64 {
    let ptr = Arc::as_ptr(&k.turn_host) as usize;
    let lock = EPOCHS.get_or_init(|| RwLock::new(HashMap::new()));
    if let Ok(g) = lock.read()
        && let Some(ep) = live_epoch(&g, ptr)
    {
        return ep;
    }
    if let Ok(mut g) = lock.write() {
        if let Some(ep) = live_epoch(&g, ptr) {
            return ep;
        }
        g.retain(|_, (w, _)| w.strong_count() > 0);
        let ep = NEXT_EPOCH.fetch_add(1, Ordering::Relaxed);
        g.insert(ptr, (Arc::downgrade(&k.turn_host), ep));
        return ep;
    }
    NEXT_EPOCH.fetch_add(1, Ordering::Relaxed)
}
fn stat_reg(fd: &File, name: &str) -> Option<Option<FileStamp>> {
    match fstatat(fd, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
        Err(Errno::ENOENT) => Some(None),
        Err(_) => None,
        Ok(s) => {
            let reg = (SFlag::from_bits_truncate(s.st_mode) & SFlag::S_IFMT) == SFlag::S_IFREG;
            let a = (s.st_dev, s.st_ino, s.st_mode, s.st_nlink, s.st_size);
            let t = (s.st_mtime, s.st_mtime_nsec, s.st_ctime, s.st_ctime_nsec);
            (reg && s.st_nlink == 1).then_some(Some((a, t)))
        }
    }
}
fn not_racy(s: FileStamp, at: SystemTime) -> bool {
    (|| -> Option<bool> {
        let (c, now) = (
            at.duration_since(UNIX_EPOCH).ok()?,
            SystemTime::now().duration_since(UNIX_EPOCH).ok()?,
        );
        let (ms, mn, cs, cn) = s.1;
        let ok = now >= c && (0..1_000_000_000).contains(&mn) && (0..1_000_000_000).contains(&cn);
        let cut = i128::try_from(c.as_nanos()).ok()? - RACY_NS;
        let mtime = i128::from(ms) * 1_000_000_000 + i128::from(mn);
        let ctime = i128::from(cs) * 1_000_000_000 + i128::from(cn);
        Some(ok && mtime < cut && ctime < cut)
    })()
    .unwrap_or(false)
}
pub(super) fn snapshot_stamps(fd: &File) -> Option<PolicyStamps> {
    let mut cands = [None; CANDIDATES];
    for (slot, name) in cands.iter_mut().zip(INSTRUCTION_CANDIDATES) {
        *slot = stat_reg(fd, name)?;
    }
    Some((stat_reg(fd, ".hexignore")?, cands))
}
fn stamp_ok(fd: &File, name: &str, exp: Option<FileStamp>, at: SystemTime) -> bool {
    matches!(stat_reg(fd, name), Some(cur) if cur == exp && cur.is_none_or(|s| not_racy(s, at)))
}
fn put_cap<K: Eq + Hash + Clone, V>(
    m: &mut HashMap<K, V>,
    cap: usize,
    k: K,
    v: V,
    seq: fn(&V) -> u64,
) {
    if m.len() >= cap
        && !m.contains_key(&k)
        && let Some(old) = m.iter().min_by_key(|(_, x)| seq(x)).map(|(k, _)| k.clone())
    {
        m.remove(&old);
    }
    m.insert(k, v);
}
pub(super) fn evict(k: &Kernel, sid: &SessionId, policy: Option<(&WorkspaceScopeId, &str, &str)>) {
    let (db, ep) = (k.store.db.db_path().to_path_buf(), daemon_epoch(k));
    if let Some(lock) = CACHE.get()
        && let Ok(mut g) = lock.write()
    {
        g.hints.remove(&(db.clone(), ep, sid.clone()));
        if let Some((scope, gen_id, fp)) = policy {
            g.policies
                .remove(&(db, ep, scope.clone(), gen_id.to_owned(), fp.to_owned()));
        }
    }
}
pub(in crate::transport::wire) fn evict_session(k: &Kernel, sid: &SessionId) {
    evict(k, sid, None);
}
fn probe_hit(k: &Kernel, sid: &SessionId) -> Option<FastHit> {
    let (db, ep) = (k.store.db.db_path().to_path_buf(), daemon_epoch(k));
    let (h, c) = {
        let g = CACHE.get()?.read().ok()?;
        let h = g.hints.get(&(db.clone(), ep, sid.clone()))?.clone();
        let pk = (db, ep, h.0.clone(), h.1.clone(), h.3.clone());
        (h, g.policies.get(&pk)?.clone())
    };
    let path = &h.2;
    if path.iter().any(|p| p.eq_ignore_ascii_case(".git")) || !workspace::allowed(path).ok()? {
        return None;
    }
    let fd = open_dir_fd_only(path).ok()?;
    let fp = workspace::directory_fingerprint(path, &fd.metadata().ok()?).ok()?;
    let resolved = crate::memory::WorkspaceScope::resolve(Some(path))
        .ok()?
        .id()?;
    let cands_ok = INSTRUCTION_CANDIDATES
        .iter()
        .zip((c.0).1)
        .all(|(n, st)| stamp_ok(&fd, n, st, c.1));
    (fp == h.3 && resolved == h.0.as_str() && stamp_ok(&fd, ".hexignore", (c.0).0, c.1) && cands_ok)
        .then_some((h.0, h.1, h.2, h.3, c.2, c.3))
}
pub(in crate::transport::wire) fn try_fast(
    k: &Kernel,
    s: &Session,
    sid: &SessionId,
) -> Result<FastSessionInstructions> {
    match k.gate.application(s) {
        Ok(_) => {
            Ok(probe_hit(k, sid)
                .map_or(FastSessionInstructions::Miss, FastSessionInstructions::Hit))
        }
        Err(Error::Denied | Error::Stale) => {
            evict(k, sid, None);
            Ok(FastSessionInstructions::Denied)
        }
        Err(err) => Err(err),
    }
}
pub(super) fn store(
    k: &Kernel,
    sid: &SessionId,
    h: (WorkspaceScopeId, String, PathBuf, String),
    stamps: PolicyStamps,
    at: SystemTime,
    payload: (u64, Option<&str>),
) {
    let (db, ep) = (k.store.db.db_path().to_path_buf(), daemon_epoch(k));
    let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
    let pk = (db.clone(), ep, h.0.clone(), h.1.clone(), h.3.clone());
    let Ok(mut g) = CACHE.get_or_init(|| RwLock::new(State::default())).write() else {
        return;
    };
    let val = (stamps, at, payload.0, payload.1.map(Arc::from), seq);
    put_cap(&mut g.policies, MAX_POLICIES, pk, val, |v| v.4);
    put_cap(
        &mut g.hints,
        MAX_HINTS,
        (db, ep, sid.clone()),
        (h.0, h.1, h.2, h.3, seq),
        |v| v.4,
    );
}
