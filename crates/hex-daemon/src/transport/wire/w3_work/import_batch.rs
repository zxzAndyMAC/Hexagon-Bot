//! Two-stage streaming external drop import (`INV-V38-DROP-01`, `INV-V38-DROP-02`).
//! Scale-to-Zero bounded in-memory batch registry (120s TTL, 0 SQLite DDL, <= 64 KiB chunks).

use super::{files, tree_ops::*, *};
use crate::transport::Reply as PrivReply;
use hex_core::{PrivacyShield, workspace_tree_policy::*};
use nix::libc::{O_CLOEXEC, O_DIRECTORY, O_NOFOLLOW, O_NONBLOCK};
use nix::{dir::Entry, errno::Errno, fcntl::*, sys::stat::*, unistd::*};
use std::io::{Read, Write};
use std::{collections::*, fs::File, os::unix::fs::*, path::*, sync::*, time::*};

const BATCH_TTL: Duration = Duration::from_secs(120);
const MAX_BATCHES: usize = 16;
type OwnerKey = (uuid::Uuid, u64, u64, SessionId, WorkspaceScopeId);
type StatPin = (u64, u64, i64, [i64; 4]);
type Choice<'a> = Option<(DropConflictResolution, Option<&'a Sha256Hex>)>;
type ConflictHit = (Sha256Hex, bool);
type DstPlan = (String, Option<StatPin>);
type OvMap = HashMap<String, CommitDroppedImportDecision>;
type DefRes = Option<DropConflictResolution>;
type DevIno = (u64, u64);
type RootFp = (String, String);
type ScanOut = (Vec<StagedFile>, u32, u32);
#[derive(Clone)]
struct StagedFile(PathBuf, DevIno, u64, String, Option<ConflictHit>);
struct StagedBatch(OwnerKey, RootFp, Instant, Vec<StagedFile>, (u32, u32));
#[derive(Default)]
struct Registry(HashMap<String, StagedBatch>);
static REG: OnceLock<Mutex<Registry>> = OnceLock::new();

impl Registry {
    fn insert(&mut self, id: &ImportBatchId, b: StagedBatch, now: Instant) -> Result<()> {
        self.0.retain(|_, v| v.2 > now);
        require(self.0.len() < MAX_BATCHES).map_err(|_| Error::Exhausted)?;
        self.0.insert(id.as_str().into(), b);
        Ok(())
    }
    fn take(
        &mut self,
        id: &ImportBatchId,
        owner: &OwnerKey,
        ovs: &OvMap,
        now: Instant,
    ) -> Result<StagedBatch> {
        self.0.retain(|_, v| v.2 > now);
        let b = self.0.get(id.as_str()).ok_or(Error::Stale)?;
        allow(&b.0 == owner)?;
        let known = |k: &str| b.3.iter().any(|sf| sf.4.is_some() && sf.3 == k);
        valid(ovs.keys().all(|k| known(k)))?;
        self.0.remove(id.as_str()).ok_or(Error::Stale)
    }
}
fn lock_reg() -> Result<MutexGuard<'static, Registry>> {
    let m = REG.get_or_init(Default::default);
    m.lock().map_err(|_| Error::Stopped)
}
fn owner_key(k: &Kernel, s: &Session, sid: &SessionId, sc: &WorkspaceScopeId) -> Result<OwnerKey> {
    let (a, g) = (k.gate.application(s)?, k.gate.local_generation(s)?);
    Ok((a, k.epoch.get(), g, sid.clone(), sc.clone()))
}
struct TempGuard(File, Option<String>);
impl Drop for TempGuard {
    fn drop(&mut self) {
        if let Some(n) = self.1.take() {
            let _ = unlinkat(&self.0, n.as_str(), UnlinkatFlags::NoRemoveDir);
        }
    }
}
fn join_rel(base: &str, leaf: &str) -> String {
    if base.is_empty() {
        return leaf.into();
    }
    format!("{base}/{leaf}")
}
fn stat_pin(s: &FileStat) -> StatPin {
    let t = [s.st_mtime, s.st_mtime_nsec, s.st_ctime, s.st_ctime_nsec];
    (s.st_dev as u64, s.st_ino, s.st_size, t)
}
fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |z, (x, y)| z | (x ^ y)) == 0
}
fn is_protected(sh: &PrivacyShield, name: &str, rel: &str, dir: bool) -> bool {
    let lo = name.to_ascii_lowercase();
    let blocked = matches!(lo.as_str(), ".ds_store" | "thumbs.db")
        || lo.starts_with(".env")
        || lo.starts_with(".hex-import-")
        || lo.starts_with(".hex-write-");
    blocked
        || files::is_protected_patch_path(rel)
        || validate_workspace_rel_path(rel, false).is_err()
        || !sh.evaluate(rel, dir).is_allowed()
}
fn collect_ancestors(fd: &File, abs: &Path) -> Result<Vec<DevIno>> {
    let m = fd.metadata()?;
    let mut set = HashSet::from([(m.dev(), m.ino())]);
    for p in abs.ancestors().skip(1) {
        let ms = [std::fs::symlink_metadata(p), std::fs::metadata(p)];
        set.extend(ms.into_iter().flatten().map(|m| (m.dev(), m.ino())));
    }
    Ok(set.into_iter().collect())
}
fn read_chunks(f: &mut File, mut on: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
    let mut buf = vec![0u8; DROP_STREAM_COPY_CHUNK_BYTES];
    while let n @ 1.. = f.read(&mut buf)? {
        on(&buf[..n])?;
    }
    Ok(())
}
fn stream_sha256(f: &mut File) -> Result<Sha256Hex> {
    let mut h = hex_core::Sha256::new();
    read_chunks(f, |b| {
        h.update(b);
        Ok(())
    })?;
    Ok(Sha256Hex::new(h.finalize().to_hex()))
}
fn stream_copy(src: &mut File, dst: &mut File, expected: u64, written: &mut u64) -> Result<()> {
    let mut bytes = 0u64;
    read_chunks(src, |b| {
        bytes = bytes.saturating_add(b.len() as u64);
        *written = written.saturating_add(b.len() as u64);
        let ok = bytes <= MAX_DROP_SINGLE_FILE_BYTES.min(expected);
        valid(ok && *written <= MAX_DROP_BATCH_TOTAL_BYTES)?;
        Ok(dst.write_all(b)?)
    })?;
    Ok(dst.sync_all()?)
}
fn same_meta(m: &std::fs::Metadata, dir: bool, dev: u64, ino: u64) -> bool {
    (m.dev(), m.ino(), m.is_dir(), m.is_file()) == (dev, ino, dir, !dir)
}
fn open_verified(src: &Path, dir: bool, dev: u64, ino: u64) -> Result<(File, u64)> {
    let pre = std::fs::symlink_metadata(src).map_err(|_| Error::Denied)?;
    allow(same_meta(&pre, dir, dev, ino))?;
    let fl = [O_NONBLOCK, O_DIRECTORY][usize::from(dir)] | O_NOFOLLOW | O_CLOEXEC;
    let mut opt = File::options();
    opt.read(true).custom_flags(fl);
    let fd = opt.open(src).map_err(|_| Error::Denied)?;
    let fm = fd.metadata()?;
    allow(same_meta(&fm, dir, dev, ino))?;
    Ok((fd, fm.len()))
}
fn inspect_conflict(r: &files::Root, sh: &PrivacyShield, rel: &str) -> Result<Option<ConflictHit>> {
    let (p, leaf) = split_parent(rel);
    let pfd = match open_dir_nofollow(r, sh, p) {
        Ok(fd) => fd,
        Err(Error::Rpc(ErrorCode::NotFound)) => return Ok(None),
        Err(e) => return Err(e),
    };
    let st = match fstatat(&pfd, leaf, AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(st) => st,
        Err(Errno::ENOENT) => return Ok(None),
        Err(_) => return Err(Error::Denied),
    };
    let k = file_kind(&st);
    let is_dir = k == SFlag::S_IFDIR;
    let sha = if k == SFlag::S_IFREG {
        let fd = openat(&pfd, leaf, o_ro_nf(), Mode::empty()).map_err(|_| Error::Denied)?;
        stream_sha256(&mut File::from(fd))?
    } else {
        let tag = if is_dir { "dir" } else { "special" };
        let raw = format!("{tag}:{}:{}", st.st_dev, st.st_ino);
        Sha256Hex::new(hex_core::sha256(raw.as_bytes()).to_hex())
    };
    Ok(Some((sha, is_dir)))
}
fn scan_sources(s: &[PathBuf], dst: &str, anc: &[DevIno], sh: &PrivacyShield) -> Result<ScanOut> {
    valid(!s.is_empty())?;
    let mut b = DropBatchBudgetInput {
        top_level_items: s.len(),
        ..Default::default()
    };
    check_drop_batch_budget(&b).map_err(map_policy_err)?;
    let (mut out, mut seen, mut sp, mut sp_a, mut ss) =
        (Vec::new(), HashSet::new(), 0u32, 0u32, 0u32);
    let mut stack: Vec<(File, PathBuf, String, usize)> = Vec::new();
    let mut admit = |nm: &str, rel: &str, di, d, reg: Option<(u64, PathBuf)>| -> Result<bool> {
        valid(!has_ancestor_inode_cycle(di, anc))?;
        if is_protected(sh, nm, rel, reg.is_none()) {
            sp_a += 1;
            return Ok(false);
        }
        require(seen.insert(rel.to_ascii_lowercase()))?;
        b.max_depth = b.max_depth.max(d);
        if let Some((sz, p)) = reg {
            b.total_files += 1;
            b.max_single_file_bytes = b.max_single_file_bytes.max(sz);
            b.total_bytes = b.total_bytes.saturating_add(sz);
            out.push(StagedFile(p, di, sz, rel.into(), None));
        }
        check_drop_batch_budget(&b).map_err(map_policy_err)?;
        Ok(true)
    };
    for src in s {
        allow(src.is_absolute())?;
        let Some(nm) = src.file_name().and_then(|n| n.to_str()) else {
            sp += 1;
            continue;
        };
        let m = std::fs::symlink_metadata(src).map_err(|_| Error::Denied)?;
        match (m.is_symlink(), m.is_dir(), m.is_file()) {
            (true, _, _) => ss += 1,
            (false, false, false) => sp += 1,
            (_, is_dir, _) => {
                let (fd, len) = open_verified(src, is_dir, m.dev(), m.ino())?;
                let rel = join_rel(dst, nm);
                let reg = (!is_dir).then(|| (len, src.clone()));
                if admit(nm, &rel, (m.dev(), m.ino()), usize::from(is_dir), reg)? && is_dir {
                    stack.push((fd, src.clone(), rel, 1));
                }
            }
        }
    }
    let nf = AtFlags::AT_SYMLINK_NOFOLLOW;
    while let Some((dfd, dabs, pfx, depth)) = stack.pop() {
        for item in open_dir_rd(&dfd)?.iter() {
            let e = item.map_err(|_| Error::Denied)?;
            if matches!(e.file_name().to_bytes(), b"." | b"..") {
                continue;
            }
            let n = e.file_name().to_str().ok();
            let Some((nm, st)) = n.and_then(|n| Some((n, fstatat(&dfd, n, nf).ok()?))) else {
                sp += 1;
                continue;
            };
            let (rel, di) = (join_rel(&pfx, nm), (st.st_dev as u64, st.st_ino));
            match file_kind(&st) {
                SFlag::S_IFLNK => ss += 1,
                SFlag::S_IFDIR if admit(nm, &rel, di, depth + 1, None)? => {
                    stack.push((open_subdir(&dfd, nm)?, dabs.join(nm), rel, depth + 1));
                }
                SFlag::S_IFDIR => {}
                SFlag::S_IFREG => {
                    let sz = u64::try_from(st.st_size).map_err(|_| Error::Invalid)?;
                    admit(nm, &rel, di, depth + 1, Some((sz, dabs.join(nm))))?;
                }
                _ => sp += 1,
            }
        }
    }
    Ok((out, sp + sp_a, ss))
}
struct RunCtx<'a>(&'a Kernel, &'a files::Root, &'a PrivacyShield);
impl RunCtx<'_> {
    fn dst(&self, p: &File, l: &str, f: &StagedFile, r: Choice<'_>) -> Result<Option<DstPlan>> {
        match r {
            Some((DropConflictResolution::KeepBoth, _)) => {
                let lo = |e: Entry| e.file_name().to_str().ok().map(str::to_ascii_lowercase);
                let ex: HashSet<_> = open_dir_rd(p)?.iter().flatten().filter_map(lo).collect();
                let c = next_keep_both_name(l, false, |s| ex.contains(&s.to_ascii_lowercase()))
                    .map_err(map_policy_err)?;
                let crel = join_rel(split_parent(&f.3).0, &c);
                allow(!is_protected(self.2, &c, &crel, false))?;
                Ok(Some((c, None)))
            }
            Some((DropConflictResolution::Overwrite, csha)) => {
                let Some((sha, false)) = f.4.as_ref() else {
                    return Ok(None);
                };
                let Ok(fd) = openat(p, l, o_ro_nf(), Mode::empty()) else {
                    return Ok(None);
                };
                let (st, mut cur) = (fstat(&fd).map_err(|_| Error::Denied)?, File::from(fd));
                let ok = csha.is_none_or(|c| ct_eq(c.as_str(), sha.as_str()))
                    && file_kind(&st) == SFlag::S_IFREG
                    && st.st_nlink == 1
                    && ct_eq(stream_sha256(&mut cur)?.as_str(), sha.as_str());
                Ok(ok.then(|| (l.to_owned(), Some(stat_pin(&st)))))
            }
            _ => Ok(Some((l.to_owned(), None))),
        }
    }
    fn publish_one(&self, sf: &StagedFile, res: Choice<'_>, w: &mut u64) -> Result<Option<bool>> {
        if matches!(res, Some((DropConflictResolution::Skip, _))) {
            return Ok(Some(false));
        }
        let (mut src, _) = open_verified(&sf.0, false, sf.1.0, sf.1.1)?;
        let rel = sf.3.clone();
        let (pfd, leaf, tmp, mut tfd, sh) = call_locked(self.0, self.1.clone(), move |r| {
            let sh = load_healthy_shield(r)?;
            let (pfd, leaf) = r.ensure_parent_dirs(&rel, &sh)?;
            let tmp = format!(".hex-import-{}", fresh());
            let m = Mode::from_bits_truncate(0o644);
            let tfd = openat(&pfd, tmp.as_str(), o_create_excl(), m).map_err(|_| Error::Denied)?;
            Ok((pfd, leaf.to_owned(), tmp, File::from(tfd), sh))
        })?;
        let mut g = TempGuard(pfd, Some(tmp.clone()));
        let Some((dst, pin)) = RunCtx(self.0, self.1, &sh).dst(&g.0, &leaf, sf, res)? else {
            return Ok(None);
        };
        stream_copy(&mut src, &mut tfd, sf.2, w)?;
        drop(tfd);
        let rel = sf.3.clone();
        call_locked(self.0, self.1.clone(), move |r| {
            let sh = load_healthy_shield(r)?;
            let p_rel = split_parent(&rel).0;
            let live = open_dir_nofollow(r, &sh, p_rel)?;
            let (sm, lm) = (g.0.metadata()?, live.metadata()?);
            require(sm.dev() == lm.dev() && sm.ino() == lm.ino())?;
            allow(!is_protected(&sh, &dst, &join_rel(p_rel, &dst), false))?;
            if let Some(exp) = pin {
                let cur = fstatat(&g.0, dst.as_str(), AtFlags::AT_SYMLINK_NOFOLLOW).ok();
                if cur.as_ref().map(stat_pin) != Some(exp) {
                    return Ok(None);
                }
                renameat(&g.0, tmp.as_str(), &g.0, dst.as_str()).map_err(|_| Error::Stale)?;
                g.1 = None;
            } else if let Err(e) = linkat(&g.0, tmp.as_str(), &g.0, dst.as_str(), AtFlags::empty())
            {
                return (e == Errno::EEXIST).then_some(None).ok_or(Error::Denied);
            }
            files::sync_dir_best_effort(&g.0)?;
            Ok(Some(true))
        })
    }
    fn run_all(&self, fs: &[StagedFile], ovs: &OvMap, def: DefRes) -> Result<(u32, Vec<String>)> {
        let (mut written, mut count, mut aborted) = (0u64, 0u32, Vec::new());
        for sf in fs {
            let ov = ovs.get(&sf.3);
            let res = match sf.4.as_ref().map(|_| ov.map(|d| d.resolution).or(def)) {
                Some(Some(r)) => Some((r, ov.and_then(|d| d.expected_sha256.as_ref()))),
                Some(None) => {
                    aborted.push(sf.3.clone());
                    continue;
                }
                None => None,
            };
            match self.publish_one(sf, res, &mut written)? {
                Some(true) => count += 1,
                Some(false) => {}
                None => aborted.push(sf.3.clone()),
            }
        }
        if count > 0 {
            self.0.changes.notify();
        }
        Ok((count, aborted))
    }
}
pub(in crate::transport) fn stage_dropped_import(
    k: &Kernel,
    s: &Session,
    session_id: SessionId,
    scope_id: WorkspaceScopeId,
    target_rel_dir: &str,
    sources: Vec<PathBuf>,
) -> Result<PrivReply> {
    let owner = owner_key(k, s, &session_id, &scope_id)?;
    let target = validate_workspace_rel_path(target_rel_dir, true).map_err(map_policy_err)?;
    let _scm = k.store.scm.admission.try_read().map_err(|_| Error::Stale)?;
    let (root, sh) = load_idle_root(k, s, session_id.clone(), scope_id.clone())?;
    let tfd = open_dir_nofollow(&root, &sh, &target)?;
    let anc = collect_ancestors(&tfd, &root.path().join(&target))?;
    let (mut files, sp, ss) = scan_sources(&sources, &target, &anc, &sh)?;
    let mut conflicts = Vec::new();
    for sf in &mut files {
        if let Some((sha, is_dir)) = inspect_conflict(&root, &sh, &sf.3)? {
            sf.4 = Some((sha.clone(), is_dir));
            conflicts.push(StagedDropConflict {
                rel_path: sf.3.clone(),
                expected_sha256: sha,
                is_dir,
            });
        }
    }
    let (batch_id, auto_committed) = (ImportBatchId::new(fresh()), conflicts.is_empty());
    let mut res = StageDroppedImportResult {
        batch_id: batch_id.clone(),
        session_id,
        scope_id,
        target_rel_dir: target,
        auto_committed,
        imported_count: 0,
        conflicts,
        skipped_protected_count: sp,
        skipped_symlink_count: ss,
        expires_at_ms: SafeU64::ZERO,
    };
    if res.auto_committed {
        let ctx = RunCtx(k, &root, &sh);
        res.imported_count = ctx.run_all(&files, &OvMap::new(), None)?.0;
        return Ok(PrivReply::DroppedImportStaged(res));
    }
    res.expires_at_ms = safe(now()?.get().saturating_add(BATCH_TTL.as_millis() as u64))?;
    let bytes = serde_json::to_vec(&res).map_err(|_| Error::Invalid)?.len();
    valid(bytes <= MAX_V38_RESPONSE_PAYLOAD_BYTES)?;
    let (t, fp) = (Instant::now(), (root.generation, root.directory));
    let b = StagedBatch(owner, fp, t + BATCH_TTL, files, (sp, ss));
    lock_reg()?.insert(&batch_id, b, t)?;
    Ok(PrivReply::DroppedImportStaged(res))
}
pub(in crate::transport) fn commit_dropped_import(
    k: &Kernel,
    s: &Session,
    batch_id: ImportBatchId,
    sid: SessionId,
    sc: WorkspaceScopeId,
    default_action: Option<DropConflictResolution>,
    overrides: Vec<CommitDroppedImportDecision>,
) -> Result<PrivReply> {
    let owner = owner_key(k, s, &sid, &sc)?;
    valid(default_action.is_some() || !overrides.is_empty())?;
    valid(overrides.len() <= MAX_DROP_TOTAL_FILES)?;
    let mut ovs = OvMap::with_capacity(overrides.len());
    for item in overrides {
        validate_workspace_rel_path(&item.rel_path, false).map_err(map_policy_err)?;
        valid(ovs.insert(item.rel_path.clone(), item).is_none())?;
    }
    let _scm = k.store.scm.admission.try_read().map_err(|_| Error::Stale)?;
    let (root, sh) = load_idle_root(k, s, sid, sc)?;
    let batch = lock_reg()?.take(&batch_id, &owner, &ovs, Instant::now())?;
    require(root.generation == batch.1.0 && root.directory == batch.1.1)?;
    let ctx = RunCtx(k, &root, &sh);
    let (imported_count, conflict_aborted_paths) = ctx.run_all(&batch.3, &ovs, default_action)?;
    let out = CommitDroppedImportResult {
        batch_id,
        imported_count,
        skipped_protected_count: batch.4.0,
        skipped_symlink_count: batch.4.1,
        conflict_aborted_paths,
    };
    Ok(PrivReply::DroppedImportCommitted(out))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registry_enforces_ttl_epoch_session_replay_and_capacity() -> Result<()> {
        let (g, t0, s) = (uuid::Uuid::now_v7(), Instant::now(), Duration::from_secs);
        let (sid, other) = (SessionId::new(fresh()), SessionId::new(fresh()));
        let sc = WorkspaceScopeId::new(format!("dir-{}", "b".repeat(64)));
        let o = |ep, u: &SessionId| (g, 1, ep, u.clone(), sc.clone());
        let bid = || ImportBatchId::new(fresh());
        let mk = |t| StagedBatch(o(7, &sid), RootFp::default(), t + BATCH_TTL, vec![], (0, 0));
        let (mut r, id, exp) = (Registry::default(), bid(), bid());
        let ok = |r: &mut Registry, k, ep, u, dt| {
            r.take(k, &o(ep, u), &OvMap::new(), t0 + s(dt)).is_ok()
        };
        r.insert(&id, mk(t0), t0)?;
        assert!(!ok(&mut r, &id, 8, &sid, 1) && !ok(&mut r, &id, 7, &other, 1));
        assert!(ok(&mut r, &id, 7, &sid, 1) && !ok(&mut r, &id, 7, &sid, 2));
        r.insert(&exp, mk(t0), t0)?;
        assert!(!ok(&mut r, &exp, 7, &sid, 121));
        (0..MAX_BATCHES).try_for_each(|_| r.insert(&bid(), mk(t0), t0))?;
        assert!(r.insert(&bid(), mk(t0), t0).is_err());
        Ok(())
    }
}
