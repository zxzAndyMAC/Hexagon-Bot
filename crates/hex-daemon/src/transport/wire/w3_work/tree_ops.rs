//! Workspace directory tree CRUD, trash inspect/prepare (`INV-V38-TREE-01`),
//! and private UDS dispatch for two-stage streaming drop imports.

pub(in crate::transport) use super::import_batch::{commit_dropped_import, stage_dropped_import};
use super::{files, *};
use crate::transport::Reply as PrivReply;
use hex_core::lock_hierarchy::{DeletionMutex, LOCK_LEVEL_DELETION, OrderedMutexGuard};
use hex_core::workspace_tree_policy::{
    MAX_TRASH_DESCENDANT_SCAN, TreePolicyError, validate_rename_operation,
    validate_trash_operation, validate_workspace_rel_path,
};
use hex_core::{HexignoreState, PrivacyShield};
use nix::{dir::Dir, errno::Errno, fcntl::*, sys::stat::*, unistd::*};
use std::{fs::File, os::unix::fs::MetadataExt, sync::*, time::*};

const TRASH_TTL: Duration = Duration::from_secs(30);
const MAX_PROOFS: usize = 64;
static DEL_LOCK: DeletionMutex<()> = DeletionMutex::new(());
type ProofEntry = (SessionId, WorkspaceScopeId, TrashProof, Instant);
static PROOFS: OnceLock<Mutex<Vec<ProofEntry>>> = OnceLock::new();

pub(super) fn allow(ok: bool) -> Result<()> {
    ok.then_some(()).ok_or(Error::Denied)
}
pub(super) fn reject_protected_tree_path(rel: &str) -> Result<()> {
    let blocked = files::is_protected_patch_path(rel)
        || rel.split('/').any(|s| {
            let lo = s.to_ascii_lowercase();
            lo.starts_with(".hex-import-") || lo.starts_with(".hex-write-")
        });
    allow(!blocked)
}
pub(super) fn o_dir_nf() -> OFlag {
    OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC
}
pub(super) fn o_ro_nf() -> OFlag {
    OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC
}
pub(super) fn o_create_excl() -> OFlag {
    OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC
}
pub(super) fn file_kind(st: &FileStat) -> SFlag {
    SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT
}
pub(super) fn split_parent(rel: &str) -> (&str, &str) {
    rel.rsplit_once('/').map_or(("", rel), |(d, n)| (d, n))
}
pub(super) fn open_dir_rd(dir: &File) -> Result<Dir> {
    let fl = OFlag::O_DIRECTORY | OFlag::O_CLOEXEC;
    Dir::openat(dir, ".", fl, Mode::empty()).map_err(|_| Error::Denied)
}
pub(super) fn open_subdir(dir: &File, name: &str) -> Result<File> {
    let fd = openat(dir, name, o_dir_nf(), Mode::empty()).map_err(|_| Error::Denied)?;
    Ok(File::from(fd))
}
pub(super) fn deletion_lock() -> Result<OrderedMutexGuard<'static, LOCK_LEVEL_DELETION, ()>> {
    DEL_LOCK.lock().map_err(|_| Error::Stale)
}
pub(super) fn map_policy_err(err: TreePolicyError) -> Error {
    match err {
        TreePolicyError::ProtectedGitPath | TreePolicyError::RootTrashForbidden => Error::Denied,
        _ => Error::Invalid,
    }
}
pub(super) fn load_healthy_shield(root: &files::Root) -> Result<PrivacyShield> {
    let sh = root.shield()?;
    allow(!matches!(sh.state(), HexignoreState::Error { .. }))?;
    Ok(sh)
}
fn map_stat_err(e: Errno) -> Error {
    if e == Errno::ENOENT {
        Error::Rpc(ErrorCode::NotFound)
    } else {
        Error::Denied
    }
}
fn check_workspace(db: &Connection, root: &files::Root, manual: bool) -> Result<()> {
    root.check(db)?;
    allow(!SessionSummary::get(db, &root.session)?.archived)?;
    context::writable(db, &root.session)?;
    let activity = turns::scope_activity(db, &root.scope)?;
    if manual {
        activity.check(false)
    } else if activity != turns::ScopeTurnActivity::Idle {
        Err(Error::Public(
            ErrorCode::Conflict,
            "Workspace busy. Finish or stop the turn before importing files.",
        ))
    } else {
        Ok(())
    }
}
pub(super) fn load_idle_root(
    k: &Kernel,
    s: &Session,
    sid: SessionId,
    sc: WorkspaceScopeId,
) -> Result<(files::Root, PrivacyShield)> {
    let root = files::Root::load(k, s, sid, sc)?;
    let r = root.clone();
    k.store.db.call(move |db| check_workspace(db, &r, false))?;
    let sh = load_healthy_shield(&root)?;
    Ok((root, sh))
}
pub(super) fn open_dir_nofollow(r: &files::Root, sh: &PrivacyShield, rel: &str) -> Result<File> {
    walk_dir_nofollow(r, sh, rel, files::check_shield)
}
fn open_ide_dir_nofollow(r: &files::Root, sh: &PrivacyShield, rel: &str) -> Result<File> {
    walk_dir_nofollow(r, sh, rel, files::check_ide_path)
}
fn walk_dir_nofollow(
    r: &files::Root,
    sh: &PrivacyShield,
    rel: &str,
    check: fn(&PrivacyShield, &str, bool) -> Result<()>,
) -> Result<File> {
    allow(!matches!(sh.state(), HexignoreState::Error { .. }))?;
    let mut dir = r.dir(None)?;
    if rel.is_empty() {
        return Ok(dir);
    }
    let mut acc = String::new();
    for seg in rel.split('/') {
        if !acc.is_empty() {
            acc.push('/');
        }
        acc.push_str(seg);
        check(sh, &acc, true)?;
        dir = File::from(openat(&dir, seg, o_dir_nf(), Mode::empty()).map_err(map_stat_err)?);
    }
    Ok(dir)
}
fn open_parent<'a>(r: &files::Root, sh: &PrivacyShield, rel: &'a str) -> Result<(File, &'a str)> {
    let (p, leaf) = split_parent(rel);
    Ok((open_ide_dir_nofollow(r, sh, p)?, leaf))
}
fn stat_checked<'a>(
    r: &files::Root,
    sh: &PrivacyShield,
    rel: &'a str,
    one_link: bool,
) -> Result<(File, &'a str, FileStat, bool, bool)> {
    let (parent, leaf) = open_parent(r, sh, rel)?;
    let st = fstatat(&parent, leaf, AtFlags::AT_SYMLINK_NOFOLLOW).map_err(map_stat_err)?;
    let k = file_kind(&st);
    let (sym, dir) = (k == SFlag::S_IFLNK, k == SFlag::S_IFDIR);
    let reg = k == SFlag::S_IFREG;
    allow(sym || dir || (reg && (!one_link || st.st_nlink == 1)))?;
    files::check_ide_path(sh, rel, dir)?;
    if hex_core::privacy_shield::is_safe_workspace_skill_path(rel, dir) {
        // Never move or trash the metadata containers, links, or unvetted siblings.
        if dir {
            allow(rel.starts_with(".hexagon/skills/"))?;
            let child = open_subdir(&parent, leaf)?;
            let opened = fstat(&child).map_err(map_stat_err)?;
            allow((opened.st_dev, opened.st_ino) == (st.st_dev, st.st_ino))?;
            for item in open_dir_rd(&child)?.iter() {
                let name = item.map_err(|_| Error::Denied)?.file_name().to_owned();
                if matches!(name.as_bytes(), b"." | b"..") {
                    continue;
                }
                allow(name.as_bytes() == b"SKILL.md")?;
                files::check_ide_path(sh, &format!("{rel}/SKILL.md"), false)?;
                let file = fstatat(&child, "SKILL.md", AtFlags::AT_SYMLINK_NOFOLLOW)
                    .map_err(map_stat_err)?;
                allow(file_kind(&file) == SFlag::S_IFREG && file.st_nlink == 1)?;
            }
        } else {
            allow(reg && st.st_nlink == 1)?;
        }
    }
    Ok((parent, leaf, st, dir, sym))
}
pub(super) fn call_locked<T: Send + 'static>(
    k: &Kernel,
    root: files::Root,
    f: impl FnOnce(&files::Root) -> Result<T> + Send + 'static,
) -> Result<T> {
    locked(k, root, false, f)
}
fn locked<T: Send + 'static>(
    k: &Kernel,
    root: files::Root,
    manual: bool,
    f: impl FnOnce(&files::Root) -> Result<T> + Send + 'static,
) -> Result<T> {
    k.store.db.call(move |db| {
        let (_del, _lease) = (deletion_lock()?, root.acquire_write_lease()?);
        check_workspace(db, &root, manual)?;
        f(&root)
    })
}
fn with_locked<T: Send + 'static>(
    k: &Kernel,
    s: &Session,
    sid: SessionId,
    sc: WorkspaceScopeId,
    f: impl FnOnce(&files::Root, &PrivacyShield) -> Result<T> + Send + 'static,
) -> Result<T> {
    let root = files::Root::load(k, s, sid, sc)?;
    let _scm = k.store.scm.admission.try_read().map_err(|_| Error::Stale)?;
    locked(k, root, true, move |r| f(r, &load_healthy_shield(r)?))
}
fn record_proof(sid: SessionId, sc: WorkspaceScopeId, p: &TrashProof, now: Instant) -> Result<()> {
    let m = PROOFS.get_or_init(Default::default);
    let mut g = m.lock().map_err(|_| Error::Stopped)?;
    g.retain(|e| e.3 > now);
    if g.len() >= MAX_PROOFS {
        g.remove(0);
    }
    g.push((sid, sc, p.clone(), now + TRASH_TTL));
    Ok(())
}
pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    let Q::InspectWorkspaceEntryForTrash {
        session_id,
        scope_id,
        rel_path,
    } = q
    else {
        return Err(Error::Invalid);
    };
    validate_trash_operation(&rel_path).map_err(map_policy_err)?;
    reject_protected_tree_path(&rel_path)?;
    let _scm = k.store.scm.admission.try_read().map_err(|_| Error::Stale)?;
    let root = files::Root::load(k, s, session_id, scope_id.clone())?;
    let info = k.store.db.call(move |db| {
        root.check(db)?;
        allow(!SessionSummary::get(db, &root.session)?.archived)?;
        let sh = load_healthy_shield(&root)?;
        let (parent, leaf, _, dir, is_symlink) = stat_checked(&root, &sh, &rel_path, false)?;
        let is_dir = dir && !is_symlink;
        let (descendant_count, count_capped) = if is_dir {
            count_descendants(&parent, leaf)?
        } else {
            (0, false)
        };
        Ok(TrashInspectResult {
            rel_path,
            is_dir,
            is_symlink,
            descendant_count,
            count_capped,
        })
    })?;
    Ok(R::WorkspaceEntryTrashInfo { scope_id, info })
}
pub(super) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    let ack = match c {
        C::CreateWorkspaceEntry {
            session_id,
            scope_id,
            rel_path,
            kind,
        } => {
            let rel = validate_workspace_rel_path(&rel_path, false).map_err(map_policy_err)?;
            reject_protected_tree_path(&rel)?;
            let (is_dir, p) = (kind == WorkspaceEntryKind::Directory, rel.clone());
            with_locked(k, s, session_id, scope_id.clone(), move |root, sh| {
                files::check_ide_path(sh, &p, is_dir)?;
                let (parent, leaf) = open_parent(root, sh, &p)?;
                let me = |e| match e {
                    Errno::EEXIST => Error::Stale,
                    _ => Error::Denied,
                };
                if is_dir {
                    mkdirat(&parent, leaf, Mode::from_bits_truncate(0o755)).map_err(me)?;
                } else {
                    let m = Mode::from_bits_truncate(0o644);
                    openat(&parent, leaf, o_create_excl(), m).map_err(me)?;
                }
                files::sync_dir_best_effort(&parent)
            })?;
            A::WorkspaceEntryCreated {
                scope_id,
                rel_path: rel,
                kind,
            }
        }
        C::RenameWorkspaceEntry {
            session_id,
            scope_id,
            from_rel_path,
            to_rel_path,
        } => {
            validate_rename_operation(&from_rel_path, &to_rel_path).map_err(map_policy_err)?;
            reject_protected_tree_path(&from_rel_path)?;
            reject_protected_tree_path(&to_rel_path)?;
            let (f, t) = (from_rel_path.clone(), to_rel_path.clone());
            with_locked(k, s, session_id, scope_id.clone(), move |r, sh| {
                rename_locked(r, sh, &f, &t)
            })?;
            A::WorkspaceEntryRenamed {
                scope_id,
                from_rel_path,
                to_rel_path,
            }
        }
        _ => return Err(Error::Invalid),
    };
    k.changes.notify();
    Ok(ack)
}
fn rename_locked(r: &files::Root, sh: &PrivacyShield, from: &str, to: &str) -> Result<()> {
    let (fp, fl, st, dir, sym) = stat_checked(r, sh, from, false)?;
    files::check_ide_path(sh, to, dir)?;
    if hex_core::privacy_shield::is_safe_workspace_skill_path(to, dir) {
        if dir {
            allow(from.starts_with(".hexagon/skills/") && to.starts_with(".hexagon/skills/"))?;
            files::check_ide_path(sh, &format!("{to}/SKILL.md"), false)?;
        } else {
            allow(!sym && st.st_nlink == 1)?;
        }
    }
    let (tp, tl) = open_parent(r, sh, to)?;
    let (fm, tm) = (fp.metadata()?, tp.metadata()?);
    let same = (fm.dev(), fm.ino()) == (tm.dev(), tm.ino());
    let case_only = same && fl.eq_ignore_ascii_case(tl);
    match fstatat(&tp, tl, AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(d) => require(case_only && (d.st_dev, d.st_ino) == (st.st_dev, st.st_ino))?,
        Err(Errno::ENOENT) => {}
        Err(_) => return Err(Error::Denied),
    }
    let linked = !dir
        && !sym
        && !case_only
        && match linkat(&fp, fl, &tp, tl, AtFlags::empty()) {
            Ok(()) => true,
            Err(Errno::EEXIST) => return Err(Error::Stale),
            Err(Errno::EXDEV | Errno::EPERM | Errno::ENOTSUP) => {
                require(fstatat(&tp, tl, AtFlags::AT_SYMLINK_NOFOLLOW) == Err(Errno::ENOENT))?;
                false
            }
            Err(_) => return Err(Error::Denied),
        };
    if linked {
        if unlinkat(&fp, fl, UnlinkatFlags::NoRemoveDir).is_err() {
            let _ = unlinkat(&tp, tl, UnlinkatFlags::NoRemoveDir);
            return Err(Error::OutcomeUnknown);
        }
    } else {
        renameat(&fp, fl, &tp, tl).map_err(|e| match e {
            Errno::EEXIST | Errno::ENOTEMPTY => Error::Stale,
            Errno::ENOENT => Error::Rpc(ErrorCode::NotFound),
            _ => Error::Denied,
        })?;
    }
    files::sync_dir_best_effort(&fp)?;
    if !same {
        files::sync_dir_best_effort(&tp)?;
    }
    Ok(())
}
fn count_descendants(parent: &File, leaf: &str) -> Result<(u32, bool)> {
    let (mut stack, mut count) = (vec![open_subdir(parent, leaf)?], 0usize);
    while let Some(dir) = stack.pop() {
        for item in open_dir_rd(&dir)?.iter() {
            let name = item.map_err(|_| Error::Denied)?.file_name().to_owned();
            if matches!(name.as_bytes(), b"." | b"..") {
                continue;
            }
            if count >= MAX_TRASH_DESCENDANT_SCAN {
                return Ok((MAX_TRASH_DESCENDANT_SCAN as u32, true));
            }
            count += 1;
            if let Ok(st) = fstatat(&dir, name.as_c_str(), AtFlags::AT_SYMLINK_NOFOLLOW)
                && file_kind(&st) == SFlag::S_IFDIR
                && let Ok(sub) = openat(&dir, name.as_c_str(), o_dir_nf(), Mode::empty())
            {
                stack.push(File::from(sub));
            }
        }
    }
    Ok((count as u32, false))
}
pub(in crate::transport) fn prepare_workspace_trash(
    k: &Kernel,
    s: &Session,
    sid: SessionId,
    sc: WorkspaceScopeId,
    rel_path: &str,
) -> Result<PrivReply> {
    k.gate.local_generation(s)?;
    validate_trash_operation(rel_path).map_err(map_policy_err)?;
    reject_protected_tree_path(rel_path)?;
    let rel = rel_path.to_owned();
    let proof = with_locked(k, s, sid.clone(), sc.clone(), move |root, sh| {
        let (parent, _, st, dir, is_symlink) = stat_checked(root, sh, &rel, true)?;
        let pm = parent.metadata()?;
        let canonical_path = root.path().join(&rel).to_str().ok_or(Error::Denied)?.into();
        let (dev, ino) = (safe(st.st_dev as u64)?, safe(st.st_ino)?);
        let (parent_dev, parent_ino) = (safe(pm.dev())?, safe(pm.ino())?);
        let is_dir = dir && !is_symlink;
        Ok(TrashProof {
            canonical_path,
            dev,
            ino,
            parent_dev,
            parent_ino,
            is_dir,
            is_symlink,
        })
    })?;
    record_proof(sid, sc, &proof, Instant::now())?;
    Ok(PrivReply::WorkspaceTrashPrepared(proof))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trash_proof_one_time_and_30s_ttl() -> Result<()> {
        let (sid, z) = (SessionId::new(fresh()), SafeU64::from_u32);
        let sc = WorkspaceScopeId::new(format!("dir-{}", "a".repeat(64)));
        let (t0, s) = (Instant::now(), Duration::from_secs);
        let p = TrashProof {
            canonical_path: "/tmp/demo/f".into(),
            dev: z(1),
            ino: z(2),
            parent_dev: z(1),
            parent_ino: z(1),
            is_dir: false,
            is_symlink: false,
        };
        let take = |dt| {
            let Ok(mut g) = PROOFS.get_or_init(Default::default).lock() else {
                return false;
            };
            g.retain(|e| e.3 > t0 + s(dt));
            let pos = g.iter().position(|e| e.0 == sid && e.1 == sc && e.2 == p);
            pos.map(|i| g.remove(i)).is_some()
        };
        record_proof(sid.clone(), sc.clone(), &p, t0)?;
        assert!(take(5) && !take(6));
        record_proof(sid.clone(), sc.clone(), &p, t0)?;
        assert!(!take(31));
        Ok(())
    }
}
